//! Низкоуровневые операции над объектной моделью PDF поверх `lopdf`.
//!
//! Здесь собрано всё, что нужно повторно почти каждому инструменту: аккуратная
//! загрузка (в том числе зашифрованных файлов), безопасная дописка в поток
//! содержимого страницы и работа с наследуемыми атрибутами дерева страниц
//! (`/Resources`, `/MediaBox`, `/Rotate`).

use std::collections::{HashMap, HashSet, VecDeque};

use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream};
use sha2::{Digest, Sha256};

use crate::error::{AppError, AppResult};
use crate::util;

/// Прямоугольник PDF в пунктах: `[x0, y0, x1, y1]`, начало координат — левый
/// нижний угол страницы.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl Rect {
    pub fn new(x0: f32, y0: f32, x1: f32, y1: f32) -> Rect {
        Rect {
            x0: x0.min(x1),
            y0: y0.min(y1),
            x1: x0.max(x1),
            y1: y0.max(y1),
        }
    }
    pub fn width(&self) -> f32 {
        self.x1 - self.x0
    }
    pub fn height(&self) -> f32 {
        self.y1 - self.y0
    }
    pub fn to_object(self) -> Object {
        Object::Array(vec![
            Object::Real(self.x0),
            Object::Real(self.y0),
            Object::Real(self.x1),
            Object::Real(self.y1),
        ])
    }
    pub const A4: Rect = Rect {
        x0: 0.0,
        y0: 0.0,
        x1: 595.276,
        y1: 841.89,
    };
}

// ---------------------------------------------------------------------------
// Загрузка и сохранение
// ---------------------------------------------------------------------------

/// Открывает документ, при необходимости снимая шифрование.
///
/// **Пароль обязан передаваться именно сюда, при чтении файла.** Объекты
/// зашифрованного PDF расшифровываются в момент разбора: без пароля читатель
/// доходит до словаря `/Encrypt`, не может вывести ключ и молча оставляет
/// документ пустым. Попытка «сначала загрузить, потом расшифровать» выглядит
/// работающей — ошибки нет, — но на выходе даёт документ без страниц.
///
/// Признак неудачной аутентификации — оставшийся в трейлере `/Encrypt`: при
/// успешной расшифровке читатель его убирает.
///
/// Многие «защищённые» PDF используют только пароль владельца, а пароль
/// пользователя оставляют пустым — такие файлы открываются молча, без запроса.
pub fn load(path: &std::path::Path, password: Option<&str>) -> AppResult<Document> {
    // Единственная точка загрузки `lopdf` в ядре — `pdfload::load_lopdf_optimized`:
    // она вычищает раздутые массивы `/Nums` из сырых байтов потоков объектов до
    // парсера. Кэш вкладки (`doccache`) отдаёт нетронутую копию разобранного
    // документа: правка работает со своей копией и не может оставить в кэше
    // половину изменения.
    let mut doc = crate::doccache::owned(path, password)?;
    // Признак «файл был защищён» запоминаем здесь, при разборе: писатель
    // вернёт защиту при записи.
    remember_protection(&mut doc);
    Ok(doc)
}

/// Признак «файл был защищён паролем» — отдельным ключом в трейлере.
///
/// Разбор снимает защиту: объекты расшифровываются, `/Encrypt` уходит из
/// трейлера, а параметры шифрования остаются в `encryption_state`. Признак
/// «был защищён» у `lopdf` — это ровно то же поле `encryption_state`, то есть
/// он лежит рядом с параметрами и теряется вместе с ними. Свой признак
/// нужен для того, чтобы при потере параметров отказаться от записи: иначе
/// документ ушёл бы на диск открытым и молча.
///
/// В трейлере лежит только флажок: параметры шифрования, а с ними и ключ
/// файла, в трейлере хранить нельзя. В готовый файл признак не попадает —
/// писатель снимает его перед записью.
const PROTECTION_MARK: &[u8] = b"MarinPDFProtection";

/// Помечает документ: файл был защищён, защиту надо вернуть при записи.
fn remember_protection(doc: &mut Document) {
    if doc.was_encrypted() {
        doc.trailer.set(PROTECTION_MARK, Object::Boolean(true));
    }
}

/// Был ли файл защищён паролем — по собственному признаку `pdfdoc`.
///
/// Признак лежит в трейлере и ставится при разборе, поэтому он не зависит
/// от того, что осталось внутри документа: параметры шифрования можно снять,
/// а «файл был защищён» — нет.
pub fn was_protected(doc: &Document) -> bool {
    doc.trailer
        .get(PROTECTION_MARK)
        .and_then(|value| value.as_bool())
        .unwrap_or(false)
}

/// Снимает защиту с документа — намеренно.
///
/// «Снять пароль», «снять ограничения» и «перевести в PDF/A» должны
/// говорить об этом явно: пока признак «файл был защищён» лежит в трейлере,
/// писатель вернёт защиту при записи, и операция снятия не сработала бы.
pub fn strip_protection(doc: &mut Document) {
    doc.trailer.remove(PROTECTION_MARK);
    doc.encryption_state = None;
}

/// Сохраняет документ, попутно приводя объекты в порядок.
///
/// Формат записи — современный: объектные потоки и поток ссылок вместо
/// таблицы ссылок (см. [`write_document`]).
///
/// Запись идёт через временный файл: пока документ пишется, прежний файл на
/// месте цел. Иначе сбой на середине оставил бы человека с обрезанным
/// документом вместо рабочего.
pub fn save(doc: &mut Document, path: &std::path::Path) -> AppResult<()> {
    prepare(doc);
    write_document(doc, path)
}

/// Готовит документ к записи: вычищает недостижимые объекты, перенумеровывает
/// их, сжимает потоки и дописывает трейлер.
///
/// Отдельно от записи — ради [`save_cached`]: в кэш кладётся документ
/// именно в этом виде, то есть ровно тот, что уходит на диск.
fn prepare(doc: &mut Document) {
    prune_unreferenced(doc);
    doc.renumber_objects();
    doc.compress();
    prepare_trailer(doc);
}

/// Сохраняет документ и оставляет его в кэше вкладки под новым путём.
///
/// Правка «на месте» пишет новый файл, и сразу после записи его спрашивают
/// снова — признак текстового слоя, список картинок, следующая правка. Кэш
/// отдаёт уже разобранный документ, и разбирать файл заново не приходится.
///
/// Защищённый документ писатель шифрует на месте, и класть в кэш такой
/// нельзя: читатель получил бы шифротекст вместо содержимого, а параметры
/// защиты — уже обнулённые. Поэтому для него копия снимается до записи: в
/// кэш ложится содержимое, и следующая запись зашифрует его заново.
pub fn save_cached(doc: Document, path: &std::path::Path, password: Option<&str>) -> AppResult<()> {
    let mut doc = doc;
    prepare(&mut doc);
    // Копия снимается ДО записи: писатель шифрует документ на месте, и после
    // записи в кэш уехал бы зашифрованный документ с обнулёнными параметрами
    // защиты. Для незащищённого копия не нужна: там в кэш идёт сам документ.
    let cached = if was_protected(&doc) {
        Some(doc.clone())
    } else {
        None
    };
    write_document(&mut doc, path)?;
    match cached {
        Some(cached) => crate::doccache::seed(path, password, cached),
        None => crate::doccache::seed(path, password, doc),
    }
    Ok(())
}

/// Сохраняет без пересжатия потоков — используется там, где содержимое уже
/// оптимизировано (например, после сжатия изображений).
pub fn save_raw(doc: &mut Document, path: &std::path::Path) -> AppResult<()> {
    prune_unreferenced(doc);
    doc.renumber_objects();
    prepare_trailer(doc);
    write_document(doc, path)
}

/// Записывает документ в современном формате: мелкие объекты (словари,
/// массивы, описания ресурсов) уезжают в общие **объектные потоки**, а таблица
/// ссылок заменяется **потоком ссылок**.
///
/// Выигрыш зависит от числа объектов, а не от веса файла: на текстовом
/// документе с тысячами страниц это до половины размера, на книге-скане — доли
/// процента, а на двухстраничном файле — лишние сотня байт. Поэтому формат
/// включается всегда, а измерять выигрыш стоит отдельно для каждого случая.
///
/// ## Почему зашифрованные документы идут иначе
///
/// Писатель `lopdf` не шифрует ни сами объектные потоки, ни то, что в них
/// лежит: вышел бы файл, часть содержимого которого читается без пароля. По
/// спецификации (ISO 32000-1, 7.5.7) каталог шифрованного документа в
/// объектном потоке тоже недопустим. Поэтому для документа с `/Encrypt`
/// остаётся классический путь — таблица ссылок и `trailer`.
///
/// ## Откуда берётся `/Encrypt`
///
/// Документ с паролем при разборе расшифровывается, и `/Encrypt` из трейлера
/// исчезает. Чтобы защита не пропала, писатель возвращает её перед записью —
/// см. [`restore_encryption`].
///
/// ## Чего функция не делает
///
/// Не готовит документ к записи: выделение недостижимых объектов,
/// перенумерация и `/Producer` остаются на стороне вызывающего — [`save`] и
/// [`save_raw`] делают это сами. Нужен именно «голый» писатель там, где
/// `/Info` уже снят и его нельзя создавать заново.
pub fn write_document(doc: &mut Document, path: &std::path::Path) -> AppResult<()> {
    let options = save_options();
    // Признак «файл был защищён» в готовый файл не попадает, поэтому снимаем
    // его с трейлера. Если запись не вышла, признак возвращаем: документ-то
    // остался защищённым.
    let protected = doc
        .trailer
        .remove(PROTECTION_MARK)
        .and_then(|value| value.as_bool().ok())
        .unwrap_or(false);
    let result = (|| {
        // Защита возвращается до записи и после подготовки трейлера:
        // `encrypt()` обнуляет состояние, а всё, что добавится после него,
        // осталось бы открытым текстом.
        let encrypted = restore_encryption(doc, protected)?;
        util::write_via_temp(path, |temp| {
            let mut file = std::fs::File::create(temp)?;
            if encrypted {
                doc.save_to(&mut file)?;
            } else {
                doc.save_with_options(&mut file, options)?;
            }
            Ok(())
        })
    })();
    if result.is_err() && protected {
        doc.trailer.set(PROTECTION_MARK, Object::Boolean(true));
    }
    result
}

/// Возвращает документу парольную защиту, снятую при разборе.
///
/// Файл с паролем при разборе расшифровывается: `/Encrypt` уходит из трейлера,
/// а параметры шифрования остаются в `encryption_state`. Сохранённый как есть
/// такой документ вышел бы **без защиты** — и открылся бы без пароля. Поэтому
/// перед записью шифрование восстанавливается тем же состоянием, каким файл был
/// защищён: `/O` и `/U` в состоянии уже посчитаны, так что пароль остаётся
/// прежним, а ограничения — теми же.
///
/// Порядок проверок важен: `encrypt()` отказывается шифровать документ, у
/// которого `/Encrypt` уже в трейлере (`AlreadyEncrypted`). Поэтому сперва
/// смотрим, зашифрован ли документ сейчас, и только потом решаем, шифровать ли
/// заново.
fn restore_encryption(doc: &mut Document, protected: bool) -> AppResult<bool> {
    if doc.is_encrypted() {
        return Ok(true);
    }
    if !protected {
        return Ok(false);
    }
    // Файл был защищён, а параметров шифрования нет: сохранять нельзя — иначе
    // на диск ушёл бы документ без пароля, и человек считал бы его
    // защищённым.
    let Some(state) = doc.encryption_state.clone() else {
        return Err(AppError::msg(
            "Документ был защищён паролем, но параметры защиты потеряны — сохранить его без пароля нельзя",
        ));
    };
    // Ключ ревизий 2–4 выводится из идентификатора файла: без него читатель не
    // выведет ключ и не откроет документ.
    ensure_file_id(doc);
    doc.encrypt(&state).map_err(|error| {
        AppError::msg(format!(
            "Не удалось сохранить парольную защиту документа: {error}"
        ))
    })?;
    Ok(true)
}

/// Параметры записи: объектные потоки и сжатая таблица ссылок.
///
/// Уровень сжатия — девятка. Объектные потоки жмут только словари и
/// метаданные: картинки и содержимое страниц сжаты уже своими фильтрами, и
/// повторно их никто не трогает. Разница с шестёркой на таком материале — доли
/// миллисекунды, а выигрыш в байтах заметен.
pub fn save_options() -> lopdf::SaveOptions {
    lopdf::SaveOptions::builder()
        .use_object_streams(true)
        .use_xref_streams(true)
        .compression_level(9)
        .build()
}

/// Убирает из документа объекты, на которые никто не ссылается.
///
/// Заменяет `lopdf::Document::prune_objects`. У lopdf множество посещённых
/// объектов хранится вектором, а проверка «видели ли мы уже этот объект»
/// делается линейным поиском по нему. На больших документах такой обход
/// стоит квадратично: при десяти тысячах объектов один проход — это десятки
/// миллионов сравнений, и такая уборка становится заметной частью любой
/// операции сохранения. Здесь множество достижимых объектов собирается
/// обходом в ширину с `HashSet`, и время линейно по числу объектов.
///
/// Набор убираемых объектов тот же, что у lopdf: недостижимые от трейлера.
pub fn prune_unreferenced(doc: &mut Document) {
    let mut reachable: HashSet<ObjectId> = HashSet::new();
    let mut queue: VecDeque<ObjectId> = VecDeque::new();

    for (_, value) in doc.trailer.iter() {
        collect_references(value, &mut reachable, &mut queue);
    }

    while let Some(id) = queue.pop_front() {
        let Some(object) = doc.objects.get(&id) else {
            continue;
        };
        match object {
            Object::Dictionary(dict) => {
                for (_, value) in dict.iter() {
                    collect_references(value, &mut reachable, &mut queue);
                }
            }
            Object::Stream(stream) => {
                for (_, value) in stream.dict.iter() {
                    collect_references(value, &mut reachable, &mut queue);
                }
            }
            Object::Array(array) => {
                for value in array.iter() {
                    collect_references(value, &mut reachable, &mut queue);
                }
            }
            _ => {}
        }
    }

    doc.objects.retain(|id, _| reachable.contains(id));
}

/// Собирает ссылки из значения в множество достижимых объектов и в очередь
/// на обход.
fn collect_references(
    object: &Object,
    reachable: &mut HashSet<ObjectId>,
    queue: &mut VecDeque<ObjectId>,
) {
    match object {
        Object::Reference(id) => {
            if reachable.insert(*id) {
                queue.push_back(*id);
            }
        }
        Object::Array(array) => {
            for value in array.iter() {
                collect_references(value, reachable, queue);
            }
        }
        Object::Dictionary(dict) => {
            for (_, value) in dict.iter() {
                collect_references(value, reachable, queue);
            }
        }
        Object::Stream(stream) => {
            for (_, value) in stream.dict.iter() {
                collect_references(value, reachable, queue);
            }
        }
        _ => {}
    }
}

fn prepare_trailer(doc: &mut Document) {
    doc.change_producer("marinPDF");
    ensure_file_id(doc);
}

/// Гарантирует наличие идентификатора файла `/ID`.
///
/// Спецификация требует его в каждом документе, а обработчики безопасности
/// ревизий 2–4 (RC4 и AES-128) выводят из него ключ шифрования: без `/ID`
/// зашифровать файл этими алгоритмами попросту невозможно. Многие генераторы
/// PDF, включая писателя lopdf, поле не заполняют, поэтому проставляем его сами.
pub fn ensure_file_id(doc: &mut Document) {
    let has_id = doc
        .trailer
        .get(b"ID")
        .ok()
        .and_then(|o| o.as_array().ok())
        .map(|a| a.len() >= 2)
        .unwrap_or(false);
    if has_id {
        return;
    }

    // Первый элемент — постоянный идентификатор документа, второй меняется при
    // каждом сохранении. Для нового файла они совпадают.
    let permanent = uuid::Uuid::new_v4();
    doc.trailer.set(
        "ID",
        Object::Array(vec![
            Object::String(permanent.as_bytes().to_vec(), lopdf::StringFormat::Hexadecimal),
            Object::String(
                uuid::Uuid::new_v4().as_bytes().to_vec(),
                lopdf::StringFormat::Hexadecimal,
            ),
        ]),
    );
}

/// Кодирует строку по правилам текстовых строк PDF.
///
/// Однобайтовая кодировка PDFDocEncoding покрывает только латиницу: записанная
/// в неё кириллица превращается в «кракозябры» при первом же чтении. Поэтому
/// всё, что выходит за пределы ASCII, записывается в UTF-16BE с меткой порядка
/// байтов — этот вариант понимают все просмотрщики начиная с PDF 1.2.
pub fn text_string(value: &str) -> Object {
    if value.is_ascii() {
        return Object::String(value.as_bytes().to_vec(), lopdf::StringFormat::Literal);
    }
    let mut bytes = Vec::with_capacity(value.len() * 2 + 2);
    lopdf::encode_utf16_be(value, &mut bytes);
    Object::String(bytes, lopdf::StringFormat::Literal)
}

// ---------------------------------------------------------------------------
// Дерево страниц
// ---------------------------------------------------------------------------

/// Идентификаторы страниц в порядке следования в документе.
pub fn page_ids(doc: &Document) -> Vec<ObjectId> {
    doc.get_pages().into_values().collect()
}

pub fn page_count(doc: &Document) -> u32 {
    doc.get_pages().len() as u32
}

/// Идентификаторы аннотаций страницы.
///
/// `/Annots` бывает и массивом прямо в словаре страницы, и отдельным
/// объектом по ссылке — здесь разыменовываются оба случая. Словари, лежащие в
/// массиве напрямую, пропускаются: у них нет номера объекта, по которому
/// аннотацию можно найти снова.
pub fn annotation_ids(doc: &Document, page_id: ObjectId) -> Vec<ObjectId> {
    let Some(annots) = doc
        .get_dictionary(page_id)
        .ok()
        .and_then(|page| page.get(b"Annots").ok())
    else {
        return Vec::new();
    };
    let items = match annots {
        Object::Reference(id) => match doc.get_object(*id) {
            Ok(Object::Array(items)) => items,
            _ => return Vec::new(),
        },
        Object::Array(items) => items,
        _ => return Vec::new(),
    };
    items
        .iter()
        .filter_map(|item| item.as_reference().ok())
        .collect()
}

/// Разыменовывает объект до словаря, возвращая копию.
fn deref_dict(doc: &Document, obj: &Object) -> Option<Dictionary> {
    match obj {
        Object::Dictionary(d) => Some(d.clone()),
        Object::Reference(id) => doc.get_dictionary(*id).ok().cloned(),
        _ => None,
    }
}

fn deref_owned(doc: &Document, obj: &Object) -> Object {
    match obj {
        Object::Reference(id) => doc.get_object(*id).cloned().unwrap_or(Object::Null),
        other => other.clone(),
    }
}

/// Ищет атрибут страницы, поднимаясь по цепочке `/Parent`: в PDF `/Resources`,
/// `/MediaBox` и `/Rotate` могут быть заданы один раз на всё дерево страниц.
fn inherited_attribute(doc: &Document, page_id: ObjectId, key: &[u8]) -> Option<Object> {
    let mut current = Some(page_id);
    for _ in 0..64 {
        let id = current?;
        let dict = doc.get_dictionary(id).ok()?;
        if let Ok(value) = dict.get(key) {
            let resolved = deref_owned(doc, value);
            if !matches!(resolved, Object::Null) {
                return Some(resolved);
            }
        }
        current = dict.get(b"Parent").ok().and_then(|o| o.as_reference().ok());
    }
    None
}

fn object_to_f32(doc: &Document, obj: &Object) -> Option<f32> {
    match deref_owned(doc, obj) {
        Object::Integer(i) => Some(i as f32),
        Object::Real(r) => Some(r),
        _ => None,
    }
}

/// Прямоугольник страницы (`MediaBox`, `CropBox`, `TrimBox`, …) с учётом
/// наследования. Отсутствующий `CropBox` по спецификации равен `MediaBox`.
pub fn page_box(doc: &Document, page_id: ObjectId, key: &[u8]) -> Option<Rect> {
    let value = inherited_attribute(doc, page_id, key)?;
    let arr = value.as_array().ok()?;
    if arr.len() < 4 {
        return None;
    }
    let v: Vec<f32> = arr
        .iter()
        .take(4)
        .filter_map(|o| object_to_f32(doc, o))
        .collect();
    if v.len() < 4 {
        return None;
    }
    Some(Rect::new(v[0], v[1], v[2], v[3]))
}

pub fn media_box(doc: &Document, page_id: ObjectId) -> Rect {
    page_box(doc, page_id, b"MediaBox").unwrap_or(Rect::A4)
}

/// Область, которую видит пользователь: `CropBox`, а если его нет — `MediaBox`.
pub fn visible_box(doc: &Document, page_id: ObjectId) -> Rect {
    page_box(doc, page_id, b"CropBox").unwrap_or_else(|| media_box(doc, page_id))
}

/// Поворот страницы, нормализованный к 0/90/180/270.
pub fn page_rotation(doc: &Document, page_id: ObjectId) -> i64 {
    let raw = inherited_attribute(doc, page_id, b"Rotate")
        .and_then(|o| o.as_i64().ok())
        .unwrap_or(0);
    normalize_rotation(raw)
}

pub fn normalize_rotation(value: i64) -> i64 {
    let r = value % 360;
    let r = if r < 0 { r + 360 } else { r };
    // PDF допускает только кратные 90; всё остальное округляем вниз.
    (r / 90) * 90
}

/// Размеры страницы «как их видит пользователь» — с учётом поворота.
pub fn display_size(doc: &Document, page_id: ObjectId) -> (f32, f32) {
    let bx = visible_box(doc, page_id);
    let (w, h) = (bx.width(), bx.height());
    if matches!(page_rotation(doc, page_id), 90 | 270) {
        (h, w)
    } else {
        (w, h)
    }
}

/// Переносит наследуемые атрибуты (`/Resources`, `/MediaBox`, `/CropBox`,
/// `/Rotate`) непосредственно в словарь страницы.
///
/// Это обязательный шаг перед любой пересборкой дерева страниц — объединением,
/// перестановкой, извлечением. Классический пример из документации lopdf этот
/// шаг пропускает, и после слияния страницы, у которых размер или шрифты были
/// заданы на уровне узла `/Pages`, теряют их: получаются пустые листы формата
/// по умолчанию.
pub fn materialize_inherited(doc: &mut Document, page_id: ObjectId) -> AppResult<()> {
    const INHERITABLE: [&[u8]; 4] = [b"Resources", b"MediaBox", b"CropBox", b"Rotate"];
    for key in INHERITABLE {
        let has_own = doc
            .get_dictionary(page_id)
            .map(|d| d.has(key))
            .unwrap_or(false);
        if has_own {
            continue;
        }
        if let Some(value) = inherited_attribute(doc, page_id, key) {
            doc.get_dictionary_mut(page_id)?
                .set(key.to_vec(), value);
        }
    }
    Ok(())
}

/// Делает `/Pages` плоским: все страницы становятся прямыми потомками корня в
/// указанном порядке. Наследуемые атрибуты предварительно закрепляются за
/// страницами, поэтому промежуточные узлы можно безопасно выбросить.
pub fn rebuild_page_tree(doc: &mut Document, order: &[ObjectId]) -> AppResult<()> {
    for id in order {
        materialize_inherited(doc, *id)?;
    }
    let root_pages = doc
        .catalog()?
        .get(b"Pages")
        .ok()
        .and_then(|o| o.as_reference().ok())
        .ok_or_else(|| AppError::msg("В документе нет корневого узла /Pages"))?;

    for id in order {
        doc.get_dictionary_mut(*id)?
            .set("Parent", Object::Reference(root_pages));
    }

    let kids: Vec<Object> = order.iter().copied().map(Object::Reference).collect();
    let node = doc.get_dictionary_mut(root_pages)?;
    node.set("Kids", Object::Array(kids));
    node.set("Count", Object::Integer(order.len() as i64));
    // Атрибуты уровня дерева больше не нужны — они уже на страницах.
    node.remove(b"Resources");
    node.remove(b"MediaBox");
    node.remove(b"CropBox");
    node.remove(b"Rotate");
    Ok(())
}

/// Оставляет в документе только перечисленные страницы.
///
/// Страницы вырезаются одним проходом: в корневой узел `/Pages` пишется
/// список оставляемых страниц, а объекты отброшенных страниц убираются из
/// карты объектов — вместе с их потоками содержимого и ресурсами, которые
/// после этого становятся «сиротами» и исчезают при уборке недостижимых
/// объектов.
///
/// Так, а не через `lopdf::Document::delete_pages`. У lopdf удаление страницы
/// — это обход **всего** графа объектов, и обход повторяется на каждую
/// удаляемую страницу. Сам обход внутри lopdf ищет посещённые объекты
/// линейным просмотром вектора, то есть квадратичен по числу объектов. Итог:
/// удаление N страниц из документа с M объектами стоит N·M² — на практике
/// извлечение трёх страниц из документа на 600 листов занимало секунды, и
/// время росло как куб числа страниц. Здесь работа линейна: один проход по
/// страницам, одна уборка недостижимых объектов.
pub fn retain_pages(doc: &mut Document, keep: &[ObjectId]) -> AppResult<()> {
    let kept: HashSet<ObjectId> = keep.iter().copied().collect();
    let dropped: Vec<ObjectId> = doc.page_iter().filter(|id| !kept.contains(id)).collect();

    // Дерево перестраиваем до того, как уберём страницы: на этом шаге ещё
    // нужны унаследованные атрибуты (`/MediaBox`, `/Resources`), которые
    // лежат на старых узлах дерева.
    rebuild_page_tree(doc, keep)?;

    remove_objects(doc, &dropped);
    Ok(())
}

/// Удаляет объекты и все ссылки на них — одним проходом по документу.
///
/// `lopdf::Document::delete_object` делает то же самое, но обходом всего графа
/// на каждый удаляемый объект. Обход внутри lopdf ищет посещённые объекты
/// линейным просмотром вектора, то есть квадратичен по числу объектов, и на
/// больших документах обход обходится дороже самой работы. Здесь обход один
/// на весь список.
pub fn remove_objects(doc: &mut Document, ids: &[ObjectId]) {
    if ids.is_empty() {
        return;
    }
    let removed: HashSet<ObjectId> = ids.iter().copied().collect();

    for id in ids {
        doc.objects.remove(id);
    }

    // Ссылки на удалённые объекты — из закладок, примечаний, действий —
    // тоже надо убрать: иначе в файле останется ссылка на объект, которого
    // в нём уже нет.
    for object in doc.objects.values_mut() {
        strip_references(object, &removed);
    }
}

/// Вычищает ссылки на удалённые объекты из значения — во всю глубину.
///
/// Обход именно рекурсивный: ссылка на страницу часто лежит не в самом
/// словаре, а в массиве внутри него. `/Dest` закладки — это массив
/// `[номер_страницы /Fit]`, и убрав из него только прямые ссылки, мы
/// оставили бы в файле ссылку на несуществующий объект.
fn strip_references(object: &mut Object, removed: &HashSet<ObjectId>) {
    match object {
        Object::Array(array) => {
            array.retain(|item| !matches!(item, Object::Reference(id) if removed.contains(id)));
            for item in array.iter_mut() {
                strip_references(item, removed);
            }
        }
        Object::Dictionary(dict) => {
            for key in keys_to_drop(dict, removed) {
                dict.remove(&key);
            }
            for (_, value) in dict.iter_mut() {
                strip_references(value, removed);
            }
        }
        Object::Stream(stream) => {
            for key in keys_to_drop(&stream.dict, removed) {
                stream.dict.remove(&key);
            }
            for (_, value) in stream.dict.iter_mut() {
                strip_references(value, removed);
            }
        }
        _ => {}
    }
}

/// Ключи словаря, значения которых ссылаются на удаляемые объекты.
fn keys_to_drop(dict: &Dictionary, removed: &HashSet<ObjectId>) -> Vec<Vec<u8>> {
    dict.iter()
        .filter(|(_, value)| matches!(value, Object::Reference(id) if removed.contains(id)))
        .map(|(key, _)| key.clone())
        .collect()
}

/// Убирает потоки нулевой длины: они ничего не рисуют, но занимают место в
/// файле и сбивают просмотрщики.
pub fn delete_empty_streams(doc: &mut Document) {
    let empty: Vec<ObjectId> = doc
        .objects
        .iter()
        .filter(|(_, object)| matches!(object, Object::Stream(stream) if stream.content.is_empty()))
        .map(|(id, _)| *id)
        .collect();
    remove_objects(doc, &empty);
}

/// Идентификаторы страниц с указанными номерами — в порядке документа.
pub fn page_ids_for(doc: &Document, numbers: &HashSet<u32>) -> Vec<ObjectId> {
    doc.get_pages()
        .into_iter()
        .filter(|(number, _)| numbers.contains(number))
        .map(|(_, id)| id)
        .collect()
}

// ---------------------------------------------------------------------------
// Импорт страниц
// ---------------------------------------------------------------------------

/// Ключи страницы, которые в новый документ не переносятся: они уводят в
/// исходник — дерево страниц, дерево тегов, приватные данные приложения.
///
/// `/Parent` — обратная ссылка на узел дерева: у новой страницы свой
/// родитель. `/B` — «статьи» (beads): ими описывают разметку журнала, и за
/// ними потянулись бы страницы, которых в новом документе нет.
/// `/StructParents` и `/PieceInfo` — служебное: дерево тегов и данные
/// приложения не копируются. `/Thumb` — миниатюра: она весит больше самой
/// страницы, а в новом документе её всё равно никто не показывает.
const SKIP_ON_PAGE: [&[u8]; 5] = [b"Parent", b"B", b"StructParents", b"Thumb", b"PieceInfo"];

/// Ключи примечания, которые не переносятся: `/P` — обратная ссылка на
/// страницу (её проставим заново, уже на новую), `/StructParent` — ссылка на
/// дерево тегов.
const SKIP_ON_ANNOT: [&[u8]; 2] = [b"StructParent", b"P"];

/// Глубина, до которой копировщик идёт по вложенным объектам. Настоящие
/// документы укладываются в десятки уровней; длинная цепочка ссылок — уже
/// признак повреждённого файла, и обход по ней рискует переполнить стек.
const MAX_COPY_DEPTH: usize = 64;

/// Примечание, перенесённое в новый документ.
struct AnnotCopy {
    /// Копия примечания в новом документе.
    dst: ObjectId,
    /// Исходный словарь примечания: из него берутся `/Dest` и `/A`.
    src: Option<Dictionary>,
    /// Страница-хозяин: на неё указывает `/P`.
    page: Option<ObjectId>,
}

/// Пункт закладок исходного документа.
struct OutlineItem {
    /// Название.
    title: Option<Object>,
    /// Назначение (`/Dest`).
    dest: Option<Object>,
    /// Действие (`/A`).
    action: Option<Object>,
    /// Вложенные пункты.
    children: Vec<OutlineItem>,
}

/// Перенос страниц в новый документ: копировщик объектов.
///
/// Копируется не документ, а только те ветви графа, до которых дотягиваются
/// переносимые страницы. Ссылка на страницу, которая в новый документ не
/// попадает, убирается: иначе в файле осталась бы висячая ссылка, а за ней
/// потянулся бы весь исходник.
pub struct Importer<'a> {
    /// Исходный документ.
    src: &'a Document,
    /// Копия каждого перенесённого объекта: исходный номер → новый.
    map: HashMap<ObjectId, ObjectId>,
    /// Перенесённые страницы: исходная страница → её копия.
    pages: HashMap<ObjectId, ObjectId>,
    /// Все страницы исходника. Ссылка на страницу, которой нет в `pages`,
    /// означает «страница осталась позади».
    all_pages: HashSet<ObjectId>,
    /// Примечания, у которых после копирования переписываются ссылки.
    annots: Vec<AnnotCopy>,
}

impl<'a> Importer<'a> {
    pub fn new(src: &'a Document) -> Importer<'a> {
        let all_pages: HashSet<ObjectId> = src.get_pages().into_values().collect();
        Importer {
            src,
            map: HashMap::new(),
            pages: HashMap::new(),
            all_pages,
            annots: Vec::new(),
        }
    }

    /// Копировщик, который знает, во что превратились страницы источника.
    ///
    /// Нужен, когда объекты источника уже перенесены в документ назначения
    /// своим способом: остаётся переписать ссылки на страницы и перенести
    /// закладки, не копируя сами объекты заново.
    pub fn with_pages(src: &'a Document, pages: HashMap<ObjectId, ObjectId>) -> Importer<'a> {
        let all_pages: HashSet<ObjectId> = src.get_pages().into_values().collect();
        Importer {
            src,
            map: HashMap::new(),
            pages,
            all_pages,
            annots: Vec::new(),
        }
    }

    /// Копировщик для склейки: объекты источника уже перенесены в документ
    /// назначения, и осталось переписать ссылки на страницы и перенести
    /// закладки.
    ///
    /// `known` — соответствие «объект источника → объект в итоговом
    /// документе». Без него копировщик тащил бы из источника второй раз то,
    /// что уже перенесено, и в итоговом файле появились бы дубли.
    pub fn with_known(
        src: &'a Document,
        pages: HashMap<ObjectId, ObjectId>,
        known: HashMap<ObjectId, ObjectId>,
    ) -> Importer<'a> {
        let all_pages: HashSet<ObjectId> = src.get_pages().into_values().collect();
        Importer {
            src,
            map: known,
            pages,
            all_pages,
            annots: Vec::new(),
        }
    }

    /// Переносит страницы в существующий документ.
    ///
    /// Возвращает новые страницы в том же порядке, в каком были перенесены.
    /// Страницы, на которые ссылаются примечания и закладки, остаются позади:
    /// такие ссылки убираются, чтобы в файле не осталось битых и чтобы за
    /// ними не потянулся весь исходник.
    pub fn import_pages_into(
        &mut self,
        dst: &mut Document,
        pages: &[ObjectId],
        root_pages: ObjectId,
    ) -> AppResult<Vec<ObjectId>> {
        // Номера страниц выдаём заранее: ссылки между ними (переходы, закладки)
        // должны найти свою цель, даже если её переносим позже.
        let mut new_pages = Vec::with_capacity(pages.len());
        for page in pages {
            let new_id = dst.new_object_id();
            self.pages.insert(*page, new_id);
            new_pages.push(new_id);
        }
        for (page, new_id) in pages.iter().zip(&new_pages) {
            self.import_page(dst, *page, *new_id, root_pages)?;
        }
        self.fix_annotations(dst)?;
        // Ресурсы страниц часто общие на всю книгу: выбрасываем из них то,
        // чего перенесённые страницы не рисуют, иначе каждая часть после
        // разделения весила бы как вся книга.
        self.prune_unused_xobjects(dst, &new_pages);
        Ok(new_pages)
    }

    /// Переносит закладки исходника под указанный пункт.
    ///
    /// Пункт, чьё назначение ведёт на страницу, которая не переносилась,
    /// пропускается, а его вложенные пункты поднимаются на уровень выше.
    /// Возвращает перенесённые пункты этого уровня.
    pub fn import_outline_under(
        &mut self,
        dst: &mut Document,
        parent: ObjectId,
    ) -> AppResult<Vec<ObjectId>> {
        let src = self.src;
        let Ok(catalog) = src.catalog() else {
            return Ok(Vec::new());
        };
        let Ok(outlines) = catalog.get(b"Outlines") else {
            return Ok(Vec::new());
        };
        let Ok(first) = outlines.as_reference() else {
            return Ok(Vec::new());
        };
        let items = self.read_outline(Some(first), 0);
        if items.is_empty() {
            return Ok(Vec::new());
        }
        self.import_outline_level(dst, &items, parent)
    }

    /// Копирует значение из исходного документа в новый.
    ///
    /// `None` — значение нужно убрать: оно ссылается на страницу, которая в
    /// новый документ не попала, либо на объект, которого в исходнике нет.
    fn copy_value(
        &mut self,
        dst: &mut Document,
        value: &Object,
        depth: usize,
    ) -> AppResult<Option<Object>> {
        if depth > MAX_COPY_DEPTH {
            return Err(AppError::msg(
                "Документ устроен слишком глубоко: объекты вложены друг в друга больше чем на 64 уровня",
            ));
        }
        Ok(match value {
            Object::Reference(id) => match self.copy_ref(dst, *id, depth)? {
                Some(new) => Some(Object::Reference(new)),
                None => None,
            },
            Object::Array(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    match self.copy_value(dst, item, depth + 1)? {
                        Some(value) => out.push(value),
                        // Массив, в котором потерялась ссылка, целиком
                        // непригоден: одна ушедшая страница делает его
                        // бессмысленным (так устроено `/Dest`).
                        None => return Ok(None),
                    }
                }
                Some(Object::Array(out))
            }
            Object::Dictionary(dict) => Some(Object::Dictionary(self.copy_dict(dst, dict, depth)?)),
            Object::Stream(stream) => {
                let dict = self.copy_dict(dst, &stream.dict, depth)?;
                let mut copy = stream.clone();
                copy.dict = dict;
                Some(Object::Stream(copy))
            }
            other => Some(other.clone()),
        })
    }

    /// Копирует объект исходника (один раз) и возвращает его новый номер.
    fn copy_ref(
        &mut self,
        dst: &mut Document,
        id: ObjectId,
        depth: usize,
    ) -> AppResult<Option<ObjectId>> {
        if let Some(new) = self.map.get(&id) {
            return Ok(Some(*new));
        }
        if let Some(new) = self.pages.get(&id) {
            // Перенесённая страница: её копия уже создана.
            return Ok(Some(*new));
        }
        if self.all_pages.contains(&id) {
            // Страница осталась позади — ссылку убираем.
            return Ok(None);
        }
        let src = self.src;
        let Some(object) = src.get_object(id).ok() else {
            return Ok(None);
        };
        // Номер резервируем до копирования: объекты ссылаются друг на друга
        // (поле формы и его виджет), и без резерва обход не кончится.
        let new_id = dst.new_object_id();
        self.map.insert(id, new_id);
        let copied = self.copy_value(dst, object, depth + 1)?;
        match copied {
            Some(value) => {
                dst.set_object(new_id, value);
                if let Object::Dictionary(dict) = object {
                    if is_annotation(dict) {
                        self.remember_annot(new_id, Some(dict.clone()), None);
                    }
                }
                Ok(Some(new_id))
            }
            None => {
                self.map.remove(&id);
                Ok(None)
            }
        }
    }

    /// Копирует словарь: значения переносятся, ссылки на ушедшие страницы и
    /// служебные ключи — нет.
    fn copy_dict(
        &mut self,
        dst: &mut Document,
        dict: &Dictionary,
        depth: usize,
    ) -> AppResult<Dictionary> {
        let annot = is_annotation(dict);
        let mut out = Dictionary::new();
        for (key, value) in dict.iter() {
            if annot && SKIP_ON_ANNOT.contains(&key.as_slice()) {
                continue;
            }
            if annot && (key.as_slice() == b"Dest" || key.as_slice() == b"A") {
                // Назначения переписываются после копирования всех страниц:
                // они могут указывать на страницу, которая переносится позже.
                continue;
            }
            if let Some(value) = self.copy_value(dst, value, depth + 1)? {
                out.set(key.clone(), value);
            }
        }
        Ok(out)
    }

    /// Переносит страницу целиком: содержимое, ресурсы, примечания.
    fn import_page(
        &mut self,
        dst: &mut Document,
        src_page: ObjectId,
        new_page: ObjectId,
        root_pages: ObjectId,
    ) -> AppResult<()> {
        let src = self.src;
        let dict = src.get_dictionary(src_page).ok().cloned().unwrap_or_default();
        let mut out = Dictionary::new();
        for (key, value) in dict.iter() {
            if SKIP_ON_PAGE.contains(&key.as_slice()) {
                continue;
            }
            if key.as_slice() == b"Annots" {
                let list = self.annotation_list(value);
                let mut copied = Vec::with_capacity(list.len());
                for annot in list {
                    if let Some(id) = self.copy_annotation(dst, &annot, new_page)? {
                        copied.push(Object::Reference(id));
                    }
                }
                out.set(key.clone(), Object::Array(copied));
                continue;
            }
            if key.as_slice() == b"Resources" {
                // Ресурсы — отдельно: к ним добавляются те, что дают предки.
                continue;
            }
            if let Some(value) = self.copy_value(dst, value, 1)? {
                out.set(key.clone(), value);
            }
        }

        // Ресурсы: свои, с добавленными предками или унаследованные.
        let resources = match self.resources_with_ancestors(&dict) {
            Some(value) => Some(value),
            None => match dict.get(b"Resources") {
                Ok(value) => Some(value.clone()),
                Err(_) => inherited_attribute(src, src_page, b"Resources"),
            },
        };
        if let Some(value) = resources {
            if let Some(value) = self.copy_value(dst, &value, 1)? {
                out.set(b"Resources".to_vec(), value);
            }
        }

        // Наследуемые атрибуты: размер листа, обрезка, поворот.
        for key in [b"MediaBox".as_slice(), b"CropBox", b"Rotate"] {
            if out.has(key) {
                continue;
            }
            if let Some(value) = inherited_attribute(src, src_page, key) {
                if let Some(value) = self.copy_value(dst, &value, 1)? {
                    out.set(key.to_vec(), value);
                }
            }
        }

        out.set(b"Type".to_vec(), Object::Name(b"Page".to_vec()));
        out.set(b"Parent".to_vec(), Object::Reference(root_pages));
        dst.set_object(new_page, Object::Dictionary(out));
        Ok(())
    }

    /// Список примечаний страницы: это либо массив ссылок, либо ссылка на
    /// такой массив.
    fn annotation_list(&self, value: &Object) -> Vec<Object> {
        let src = self.src;
        match value {
            Object::Array(items) => items.clone(),
            Object::Reference(id) => match src.get_object(*id) {
                Ok(Object::Array(items)) => items.clone(),
                _ => vec![value.clone()],
            },
            _ => Vec::new(),
        }
    }

    /// Переносит примечание страницы.
    fn copy_annotation(
        &mut self,
        dst: &mut Document,
        value: &Object,
        page: ObjectId,
    ) -> AppResult<Option<ObjectId>> {
        match value {
            Object::Reference(id) => {
                if let Some(new) = self.map.get(id).copied() {
                    let src = self.src.get_dictionary(*id).ok().cloned();
                    self.remember_annot(new, src, Some(page));
                    return Ok(Some(new));
                }
                let src = self.src;
                let Ok(object) = src.get_object(*id) else {
                    return Ok(None);
                };
                let new_id = dst.new_object_id();
                self.map.insert(*id, new_id);
                let Some(copied) = self.copy_value(dst, object, 1)? else {
                    self.map.remove(id);
                    return Ok(None);
                };
                dst.set_object(new_id, copied);
                let original = src.get_dictionary(*id).ok().cloned();
                self.remember_annot(new_id, original, Some(page));
                Ok(Some(new_id))
            }
            Object::Dictionary(dict) => {
                // Примечание, записанное прямо в страницу, становится
                // отдельным объектом — так его можно переписать.
                let new_id = dst.new_object_id();
                let Some(copied) = self.copy_value(dst, value, 1)? else {
                    return Ok(None);
                };
                dst.set_object(new_id, copied);
                self.remember_annot(new_id, Some(dict.clone()), Some(page));
                Ok(Some(new_id))
            }
            _ => Ok(None),
        }
    }

    /// Запоминает примечание: после копирования всех страниц у него
    /// переписываются `/P`, `/Dest` и `/A`.
    fn remember_annot(&mut self, dst: ObjectId, src: Option<Dictionary>, page: Option<ObjectId>) {
        for annot in self.annots.iter_mut() {
            if annot.dst == dst {
                if annot.src.is_none() {
                    annot.src = src;
                }
                if annot.page.is_none() {
                    annot.page = page;
                }
                return;
            }
        }
        self.annots.push(AnnotCopy { dst, src, page });
    }

    /// Переписывает ссылки примечаний: `/P` — на новую страницу, `/Dest` и
    /// `/A` — на новые адреса страниц. Ссылка на страницу, которая осталась
    /// позади, убирается: висячая ссылка хуже, чем её отсутствие.
    fn fix_annotations(&mut self, dst: &mut Document) -> AppResult<()> {
        for annot in std::mem::take(&mut self.annots) {
            let Ok(mut dict) = dst.get_dictionary(annot.dst).cloned() else {
                continue;
            };
            if let Some(page) = annot.page {
                dict.set(b"P".to_vec(), Object::Reference(page));
            }
            if let Some(src) = annot.src {
                if let Ok(dest) = src.get(b"Dest") {
                    let dest = dest.clone();
                    match self.map_destination(dst, &dest)? {
                        Some(value) => dict.set(b"Dest".to_vec(), value),
                        None => {
                            dict.remove(b"Dest");
                        }
                    }
                }
                if let Ok(action) = src.get(b"A") {
                    let action = action.clone();
                    match self.map_action(dst, &action)? {
                        Some(value) => dict.set(b"A".to_vec(), value),
                        None => {
                            dict.remove(b"A");
                        }
                    }
                }
            }
            dst.set_object(annot.dst, Object::Dictionary(dict));
        }
        Ok(())
    }

    /// Переносит назначение: именованное разворачивается в явное, адрес
    /// страницы — на новый. `None` — назначение ведёт на страницу, которая
    /// осталась позади.
    fn map_destination(&mut self, dst: &mut Document, dest: &Object) -> AppResult<Option<Object>> {
        let Some(resolved) = self.resolve_destination(dest, 0) else {
            return Ok(None);
        };
        self.copy_value(dst, &resolved, 0)
    }

    /// Разворачивает назначение до явного массива `[страница /режим]`.
    fn resolve_destination(&self, dest: &Object, depth: usize) -> Option<Object> {
        if depth > 8 {
            return None;
        }
        match dest {
            Object::Array(items) => Some(Object::Array(items.clone())),
            Object::Name(name) => self
                .named_destination(name)
                .and_then(|found| self.resolve_destination(&found, depth + 1)),
            Object::String(bytes, _) => self
                .named_destination(bytes)
                .and_then(|found| self.resolve_destination(&found, depth + 1)),
            Object::Reference(id) => {
                let src = self.src;
                let object = src.get_object(*id).ok()?;
                self.resolve_destination(object, depth + 1)
            }
            Object::Dictionary(dict) => {
                let inner = dict.get(b"D").ok()?;
                self.resolve_destination(inner, depth + 1)
            }
            _ => None,
        }
    }

    /// Именованное назначение: словарь `/Dests` каталога или дерево имён
    /// `/Names /Dests`.
    fn named_destination(&self, name: &[u8]) -> Option<Object> {
        let src = self.src;
        let catalog = src.catalog().ok()?;
        if let Ok(dests) = catalog.get(b"Dests") {
            if let Some(dict) = self.deref_dict(dests) {
                if let Ok(value) = dict.get(name) {
                    return Some(self.deref(value.clone()));
                }
            }
        }
        let names = catalog.get(b"Names").ok()?;
        let tree = self.deref_dict(names)?.get(b"Dests").ok()?.clone();
        self.name_tree_lookup(&tree, name, 0)
    }

    /// Поиск по дереву имён: каждый узел читается один раз, глубина
    /// ограничена — дерево может быть повреждено.
    fn name_tree_lookup(&self, node: &Object, name: &[u8], depth: usize) -> Option<Object> {
        if depth > 32 {
            return None;
        }
        let dict = self.deref_dict(node)?;
        if let Ok(names) = dict.get(b"Names") {
            if let Ok(items) = names.as_array() {
                for pair in items.chunks(2) {
                    if let [key, value] = pair {
                        if key.as_name().map(|key| key == name).unwrap_or(false) {
                            return Some(self.deref(value.clone()));
                        }
                    }
                }
            }
        }
        let kids = dict.get(b"Kids").ok()?.as_array().ok()?.clone();
        for kid in kids {
            if let Some(found) = self.name_tree_lookup(&kid, name, depth + 1) {
                return Some(found);
            }
        }
        None
    }

    /// Переносит действие примечания. Переход (`GoTo`) переписывается на
    /// новые адреса страниц; остальные действия (ссылка, запуск, JavaScript)
    /// страниц не касаются и переносятся как есть.
    fn map_action(&mut self, dst: &mut Document, action: &Object) -> AppResult<Option<Object>> {
        let resolved = self.deref(action.clone());
        let Some(dict) = self.deref_dict(&resolved) else {
            return self.copy_value(dst, action, 0);
        };
        let is_goto = dict.get(b"S").ok().and_then(|s| s.as_name().ok())
            == Some(b"GoTo".as_slice());
        if !is_goto {
            return self.copy_value(dst, &resolved, 0);
        }
        let Ok(dest) = dict.get(b"D") else {
            return self.copy_value(dst, &resolved, 0);
        };
        let dest = dest.clone();
        let Some(mapped) = self.map_destination(dst, &dest)? else {
            // Цель — страница позади: действие убираем целиком.
            return Ok(None);
        };
        let mut out = Dictionary::new();
        for (key, value) in dict.iter() {
            if key.as_slice() == b"D" {
                out.set(key.clone(), mapped.clone());
                continue;
            }
            if let Some(value) = self.copy_value(dst, value, 1)? {
                out.set(key.clone(), value);
            }
        }
        Ok(Some(Object::Dictionary(out)))
    }

    /// Значение по ссылке — разыменованное.
    fn deref(&self, value: Object) -> Object {
        match value {
            Object::Reference(id) => self.src.get_object(id).cloned().unwrap_or(Object::Null),
            other => other,
        }
    }

    /// Словарь по ссылке — разыменованный.
    fn deref_dict(&self, value: &Object) -> Option<Dictionary> {
        match value {
            Object::Dictionary(dict) => Some(dict.clone()),
            Object::Reference(id) => self.src.get_dictionary(*id).ok().cloned(),
            _ => None,
        }
    }

    /// Ресурсы страницы вместе с теми, что добавляют предки.
    ///
    /// Часть читателей ищет ресурс по имени, поднимаясь по дереву страниц, и
    /// находит только то, что лежит в словаре самой страницы. Если предок
    /// добавлял шрифты или картинки, страница должна назвать их сама: в
    /// новом документе дерево другое, и без этого лист вышел бы пустым.
    /// Своё имя страницы важнее предкового, ближний предок — дальнего.
    fn resources_with_ancestors(&self, page: &Dictionary) -> Option<Object> {
        let src = self.src;
        let mut merged: Option<Dictionary> =
            page.get(b"Resources").ok().and_then(|r| self.deref_dict(r));
        let mut added = false;
        let mut seen = HashSet::new();
        let mut parent = page.get(b"Parent").ok().and_then(|o| o.as_reference().ok());
        while let Some(id) = parent {
            // Дерево может быть повреждено: цикл или глубина — стоп.
            if !seen.insert(id) || seen.len() > 256 {
                break;
            }
            let Ok(node) = src.get_dictionary(id) else {
                break;
            };
            parent = node.get(b"Parent").ok().and_then(|o| o.as_reference().ok());
            let Ok(theirs) = node.get(b"Resources") else {
                continue;
            };
            let Some(theirs) = self.deref_dict(theirs) else {
                continue;
            };
            let Some(mine) = merged.as_mut() else {
                merged = Some(theirs);
                continue;
            };
            for (category, entries) in theirs.iter() {
                let mut names = mine
                    .get(category)
                    .ok()
                    .and_then(|c| self.deref_dict(c))
                    .unwrap_or_default();
                let mut changed = false;
                if let Some(entries) = self.deref_dict(entries) {
                    for (name, value) in entries.iter() {
                        if !names.has(name) {
                            names.set(name.clone(), value.clone());
                            changed = true;
                        }
                    }
                }
                if changed {
                    mine.set(category.clone(), Object::Dictionary(names));
                    added = true;
                }
            }
        }
        if added {
            merged.map(Object::Dictionary)
        } else {
            None
        }
    }

    /// Читает дерево закладок исходника.
    fn read_outline(&self, first: Option<ObjectId>, depth: usize) -> Vec<OutlineItem> {
        let src = self.src;
        let mut items = Vec::new();
        let mut seen = HashSet::new();
        let mut current = first;
        while let Some(id) = current {
            if !seen.insert(id) || items.len() > 10_000 {
                break;
            }
            let Ok(dict) = src.get_dictionary(id) else {
                break;
            };
            let children = if depth < 32 {
                self.read_outline(
                    dict.get(b"First").ok().and_then(|f| f.as_reference().ok()),
                    depth + 1,
                )
            } else {
                Vec::new()
            };
            items.push(OutlineItem {
                title: dict.get(b"Title").ok().cloned(),
                dest: dict.get(b"Dest").ok().cloned(),
                action: dict.get(b"A").ok().cloned(),
                children,
            });
            current = dict.get(b"Next").ok().and_then(|n| n.as_reference().ok());
        }
        items
    }

    /// Переносит закладки, ведущие на перенесённые страницы.
    ///
    /// Закладка на страницу, которая осталась позади, не переносится: её
    /// вложенные пункты поднимаются на уровень выше — иначе они потерялись
    /// бы вместе с родителем.
    fn import_outlines(&mut self, dst: &mut Document) -> AppResult<Option<ObjectId>> {
        let src = self.src;
        let Ok(catalog) = src.catalog() else {
            return Ok(None);
        };
        let Ok(outlines) = catalog.get(b"Outlines") else {
            return Ok(None);
        };
        let Ok(first) = outlines.as_reference() else {
            return Ok(None);
        };
        let items = self.read_outline(Some(first), 0);
        if items.is_empty() {
            return Ok(None);
        }
        let root = dst.new_object_id();
        let level = self.import_outline_level(dst, &items, root)?;
        if level.is_empty() {
            return Ok(None);
        }
        dst.set_object(
            root,
            Object::Dictionary(dictionary! {
                "Type" => Object::Name(b"Outlines".to_vec()),
                "First" => Object::Reference(level[0]),
                "Last" => Object::Reference(*level.last().unwrap()),
                "Count" => Object::Integer(level.len() as i64),
            }),
        );
        Ok(Some(root))
    }

    /// Переносит один уровень закладок и связывает его: соседи и родитель.
    fn import_outline_level(
        &mut self,
        dst: &mut Document,
        items: &[OutlineItem],
        parent: ObjectId,
    ) -> AppResult<Vec<ObjectId>> {
        let mut level: Vec<ObjectId> = Vec::new();
        for item in items {
            let keep = self
                .outline_target(item)
                .and_then(|page| self.pages.get(&page).copied())
                .is_some();
            if !keep {
                // Пункт ведёт на страницу позади: сам не переносится, его
                // вложенные пункты поднимаются на этот же уровень.
                let children = self.import_outline_level(dst, &item.children, parent)?;
                level.extend(children);
                continue;
            }

            let new_id = dst.new_object_id();
            let mut dict = Dictionary::new();
            if let Some(title) = &item.title {
                if let Some(value) = self.copy_value(dst, title, 1)? {
                    dict.set(b"Title".to_vec(), value);
                }
            }
            if let Some(dest) = &item.dest {
                if let Some(value) = self.map_destination(dst, dest)? {
                    dict.set(b"Dest".to_vec(), value);
                }
            } else if let Some(action) = &item.action {
                if let Some(value) = self.map_action(dst, action)? {
                    dict.set(b"A".to_vec(), value);
                }
            }
            dict.set(b"Parent".to_vec(), Object::Reference(parent));
            dst.set_object(new_id, Object::Dictionary(dict));

            let children = self.import_outline_level(dst, &item.children, new_id)?;
            if !children.is_empty() {
                let mut child = dst.get_dictionary(new_id)?.clone();
                child.set(b"First".to_vec(), Object::Reference(children[0]));
                child.set(b"Last".to_vec(), Object::Reference(*children.last().unwrap()));
                child.set(b"Count".to_vec(), Object::Integer(children.len() as i64));
                dst.set_object(new_id, Object::Dictionary(child));
            }
            level.push(new_id);
        }

        for (index, id) in level.iter().enumerate() {
            let mut dict = dst.get_dictionary(*id)?.clone();
            dict.set(b"Parent".to_vec(), Object::Reference(parent));
            if index > 0 {
                dict.set(b"Prev".to_vec(), Object::Reference(level[index - 1]));
            } else {
                dict.remove(b"Prev");
            }
            if index + 1 < level.len() {
                dict.set(b"Next".to_vec(), Object::Reference(level[index + 1]));
            } else {
                dict.remove(b"Next");
            }
            dst.set_object(*id, Object::Dictionary(dict));
        }
        Ok(level)
    }

    /// Страница, на которую указывает пункт закладок.
    fn outline_target(&self, item: &OutlineItem) -> Option<ObjectId> {
        if let Some(dest) = &item.dest {
            if let Some(page) = self.dest_page(dest) {
                return Some(page);
            }
        }
        if let Some(action) = &item.action {
            let resolved = self.deref(action.clone());
            if let Some(dict) = self.deref_dict(&resolved) {
                let is_goto = dict.get(b"S").ok().and_then(|s| s.as_name().ok())
                    == Some(b"GoTo".as_slice());
                if is_goto {
                    if let Ok(dest) = dict.get(b"D") {
                        if let Some(page) = self.dest_page(dest) {
                            return Some(page);
                        }
                    }
                }
            }
        }
        None
    }

    /// Первая страница назначения.
    fn dest_page(&self, dest: &Object) -> Option<ObjectId> {
        let resolved = self.resolve_destination(dest, 0)?;
        let array = resolved.as_array().ok()?;
        array.first()?.as_reference().ok()
    }

    /// Убирает из ресурсов страницы те XObject-ы, которых она не рисует.
    ///
    /// В книге страницы часто делят один словарь ресурсов: в нём тысячи
    /// картинок, а рисует каждая страница две-три. Если перенести словарь как
    /// есть, каждая часть после разделения потянула бы за собой всю книгу,
    /// и сумма частей весила бы больше, чем исходник. Так же поступает
    /// pdfcraft (крейт `organize`, файл `prune.rs`).
    fn prune_unused_xobjects(&mut self, dst: &mut Document, pages: &[ObjectId]) {
        // Что рисует каждая страница и что рисуют формы: ресурсы формы могут
        // быть общими с чужими, и их содержимое трогать нельзя.
        let mut drawn: HashMap<ObjectId, HashSet<Vec<u8>>> = HashMap::new();
        let mut protected: HashSet<Vec<u8>> = HashSet::new();
        for page in pages {
            if let Some(names) = self.drawn_xobjects(dst, *page, 0, &mut protected) {
                drawn.insert(*page, names);
            }
        }

        // Кто владеет словарём ресурсов: отдельный объект (словарь общий для
        // нескольких страниц) или сама страница (словарь записан в ней).
        let mut owners: HashMap<ObjectId, Vec<ObjectId>> = HashMap::new();
        for page in pages {
            let Some((object, _)) = self.page_resources(dst, *page) else {
                continue;
            };
            owners.entry(object.unwrap_or(*page)).or_default().push(*page);
        }

        for group in owners.into_values() {
            let mut keep = protected.clone();
            let mut понятно = true;
            for page in &group {
                match drawn.get(page) {
                    Some(names) => keep.extend(names.iter().cloned()),
                    None => {
                        // Содержимое страницы не разобралось — её ресурсы не
                        // трогаем: лучше лишняя картинка, чем пустой лист.
                        понятно = false;
                        break;
                    }
                }
            }
            if !понятно {
                continue;
            }
            self.prune_resources(dst, &group, &keep);
        }
    }

    /// Выбрасывает из словаря ресурсов XObject-ы, которых никто не рисует.
    fn prune_resources(
        &self,
        dst: &mut Document,
        group: &[ObjectId],
        keep: &HashSet<Vec<u8>>,
    ) {
        let Some((resources_object, mut resources)) = self.page_resources(dst, group[0]) else {
            return;
        };
        let Some((xobject_object, xobject)) = self.sub_dictionary(dst, &resources, b"XObject")
        else {
            return;
        };
        if xobject.iter().all(|(name, _)| keep.contains(name)) {
            return;
        }
        let mut left = Dictionary::new();
        for (name, value) in xobject.iter() {
            if keep.contains(name) {
                left.set(name.clone(), value.clone());
            }
        }
        if let Some(id) = xobject_object {
            dst.set_object(id, Object::Dictionary(left.clone()));
        }
        resources.set(
            b"XObject".to_vec(),
            match xobject_object {
                Some(id) => Object::Reference(id),
                None => Object::Dictionary(left),
            },
        );
        match resources_object {
            Some(id) => dst.set_object(id, Object::Dictionary(resources)),
            None => {
                let Ok(mut page) = dst.get_dictionary(group[0]).cloned() else {
                    return;
                };
                page.set(b"Resources".to_vec(), Object::Dictionary(resources));
                dst.set_object(group[0], Object::Dictionary(page));
            }
        }
    }

    /// Словарь ресурсов страницы: объект (если словарь общий) и сам словарь.
    fn page_resources(
        &self,
        dst: &Document,
        page: ObjectId,
    ) -> Option<(Option<ObjectId>, Dictionary)> {
        let dict = dst.get_dictionary(page).ok()?;
        match dict.get(b"Resources").ok()? {
            Object::Reference(id) => {
                let resources = dst.get_dictionary(*id).ok()?.clone();
                Some((Some(*id), resources))
            }
            Object::Dictionary(resources) => Some((None, resources.clone())),
            _ => None,
        }
    }

    /// Подсловарь словаря: объект (если общий) и сам словарь.
    fn sub_dictionary(
        &self,
        dst: &Document,
        dict: &Dictionary,
        key: &[u8],
    ) -> Option<(Option<ObjectId>, Dictionary)> {
        match dict.get(key).ok()? {
            Object::Reference(id) => {
                let sub = dst.get_dictionary(*id).ok()?.clone();
                Some((Some(*id), sub))
            }
            Object::Dictionary(sub) => Some((None, sub.clone())),
            _ => None,
        }
    }

    /// Имена XObject-ов, которые рисует страница. `None` — содержимое не
    /// разобралось: тогда выбрасывать ничего нельзя.
    fn drawn_xobjects(
        &self,
        dst: &Document,
        page: ObjectId,
        depth: u8,
        protected: &mut HashSet<Vec<u8>>,
    ) -> Option<HashSet<Vec<u8>>> {
        let dict = dst.get_dictionary(page).ok()?;
        let (_, resources) = self.page_resources(dst, page)?;
        let content = self.page_content(dst, &dict)?;
        let mut names = HashSet::new();
        let mut visited = HashSet::new();
        if !self.collect_drawn(
            dst,
            &resources,
            &content,
            depth,
            &mut visited,
            &mut names,
            protected,
        ) {
            return None;
        }
        Some(names)
    }

    /// Содержимое страницы: потоки содержимого, соединённые в одно.
    fn page_content(&self, dst: &Document, dict: &Dictionary) -> Option<Vec<u8>> {
        let streams = match dict.get(b"Contents").ok()? {
            Object::Reference(id) => match dst.get_object(*id) {
                Ok(Object::Array(items)) => items.clone(),
                Ok(Object::Stream(_)) => vec![Object::Reference(*id)],
                _ => Vec::new(),
            },
            Object::Array(items) => items.clone(),
            _ => Vec::new(),
        };
        let mut content = Vec::new();
        for stream in &streams {
            let Object::Reference(id) = stream else {
                continue;
            };
            let Ok(Object::Stream(stream)) = dst.get_object(*id) else {
                return None;
            };
            let Ok(bytes) = stream.get_plain_content() else {
                return None;
            };
            content.extend_from_slice(&bytes);
            content.push(b'\n');
        }
        Some(content)
    }

    /// Обходит содержимое и вложенные формы, собирая имена XObject-ов.
    fn collect_drawn(
        &self,
        dst: &Document,
        resources: &Dictionary,
        content: &[u8],
        depth: u8,
        visited: &mut HashSet<ObjectId>,
        names: &mut HashSet<Vec<u8>>,
        protected: &mut HashSet<Vec<u8>>,
    ) -> bool {
        if depth > 8 {
            return false;
        }
        let xobjects = match resources.get(b"XObject") {
            Ok(Object::Reference(id)) => match dst.get_dictionary(*id) {
                Ok(dict) => dict.clone(),
                Err(_) => return false,
            },
            Ok(Object::Dictionary(dict)) => dict.clone(),
            _ => Dictionary::new(),
        };
        for name in drawn_in_stream(content) {
            if !names.insert(name.clone()) {
                continue;
            }
            let Some(target) = xobjects
                .get(&name)
                .ok()
                .and_then(|value| value.as_reference().ok())
            else {
                continue;
            };
            if !visited.insert(target) {
                continue;
            }
            let Ok(Object::Stream(stream)) = dst.get_object(target) else {
                continue;
            };
            let Ok(bytes) = stream.get_plain_content() else {
                return false;
            };
            // Форма рисует своими ресурсами: её имена считаем нарисованными
            // тоже, а её ресурсы могут быть общими с чужими страницами.
            let form_resources = match stream.dict.get(b"Resources") {
                Ok(Object::Reference(id)) => match dst.get_dictionary(*id) {
                    Ok(dict) => dict.clone(),
                    Err(_) => return false,
                },
                Ok(Object::Dictionary(dict)) => dict.clone(),
                _ => Dictionary::new(),
            };
            let mut nested = HashSet::new();
            if !self.collect_drawn(
                dst,
                &form_resources,
                &bytes,
                depth + 1,
                visited,
                &mut nested,
                protected,
            ) {
                return false;
            }
            protected.extend(nested);
        }
        true
    }

    /// Переносит в каталог то, что не тянет за собой остальной документ:
    /// поля формы, слои, метаданные XMP, режим показа панелей.
    fn copy_catalog_extras(
        &mut self,
        dst: &mut Document,
        catalog: &mut Dictionary,
    ) -> AppResult<()> {
        let src = self.src;
        let Ok(src_catalog) = src.catalog() else {
            return Ok(());
        };
        for key in [
            b"AcroForm".as_slice(),
            b"OCProperties",
            b"Metadata",
            b"PageMode",
            b"Lang",
        ] {
            let Ok(value) = src_catalog.get(key) else {
                continue;
            };
            let value = value.clone();
            if let Some(value) = self.copy_value(dst, &value, 1)? {
                catalog.set(key.to_vec(), value);
            }
        }
        Ok(())
    }
}

/// Примечание ли это: у примечаний есть `/Subtype` и рамка.
fn is_annotation(dict: &Dictionary) -> bool {
    if dict.get(b"Type").ok().and_then(|t| t.as_name().ok()) == Some(b"Annot".as_slice()) {
        return true;
    }
    dict.has(b"Subtype") && dict.has(b"Rect") && !dict.has(b"Type")
}

/// Разделитель в потоке содержимого: на нём заканчивается имя ресурса.
fn is_delimiter(byte: u8) -> bool {
    byte.is_ascii_whitespace() || matches!(byte, b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%')
}

/// Имена XObject-ов, которые рисует содержимое потока.
///
/// Рисование картинки или формы выглядит как `/Имя Do`: сначала имя ресурса,
/// потом оператор `Do`. Разбор здесь грубый — нам нужно знать лишь, какие
/// имена встречаются, — но пробелы и переводы строк он пропускает правильно.
fn drawn_in_stream(content: &[u8]) -> Vec<Vec<u8>> {
    let mut names = Vec::new();
    let mut i = 0;
    while i < content.len() {
        if content[i] != b'/' {
            i += 1;
            continue;
        }
        let start = i + 1;
        let mut end = start;
        while end < content.len() && !is_delimiter(content[end]) {
            end += 1;
        }
        let name = content[start..end].to_vec();
        let mut j = end;
        while j < content.len() && content[j].is_ascii_whitespace() {
            j += 1;
        }
        if content[j..].starts_with(b"Do")
            && content
                .get(j + 2)
                .map(|byte| is_delimiter(*byte))
                .unwrap_or(true)
        {
            names.push(name);
            i = j + 2;
            continue;
        }
        i = end.max(start);
    }
    names
}

/// Собирает новый документ из выбранных страниц исходного.
///
/// Страницы переносятся вместе со всем, на что они ссылаются: потоками
/// содержимого, шрифтами, картинками, примечаниями. Общие объекты (шрифт на
/// всех страницах) копируются один раз. Исходный документ целиком не
/// копируется — берутся только нужные ветви, поэтому работа линейна по
/// размеру исходника, а не по числу выходных файлов.
///
/// Страницы, на которые ссылаются примечания и закладки, остаются позади:
/// такие ссылки убираются, чтобы в файле не осталось битых и чтобы за ними
/// не потянулся весь исходник. Закладки переносятся только те, что ведут на
/// перенесённые страницы.
pub fn import_pages(src: &Document, pages: &[ObjectId]) -> AppResult<Document> {
    if pages.is_empty() {
        return Err(AppError::msg("Не выбрано ни одной страницы"));
    }
    let mut dst = Document::with_version("1.7");
    let mut importer = Importer::new(src);

    // Корневой узел дерева страниц нового документа.
    let root_pages = dst.new_object_id();

    let new_pages = importer.import_pages_into(&mut dst, pages, root_pages)?;

    // Дерево страниц.
    let kids: Vec<Object> = new_pages.iter().copied().map(Object::Reference).collect();
    dst.set_object(
        root_pages,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Count" => Object::Integer(new_pages.len() as i64),
            "Kids" => Object::Array(kids),
        }),
    );

    // Каталог.
    let mut catalog = dictionary! {
        "Type" => "Catalog",
        "Pages" => Object::Reference(root_pages),
    };
    if let Some(outlines) = importer.import_outlines(&mut dst)? {
        catalog.set("Outlines", Object::Reference(outlines));
    }
    importer.copy_catalog_extras(&mut dst, &mut catalog)?;
    let catalog_id = dst.add_object(catalog);
    dst.trailer.set("Root", Object::Reference(catalog_id));

    // Метаданные документа.
    if let Ok(info) = src.trailer.get(b"Info") {
        let info = info.clone();
        if let Some(value) = importer.copy_value(&mut dst, &info, 1)? {
            dst.trailer.set("Info", value);
        }
    }
    Ok(dst)
}

// ---------------------------------------------------------------------------
// Ресурсы страницы
// ---------------------------------------------------------------------------

/// Словарь ресурсов страницы с учётом наследования от узлов `/Pages`. Копия:
/// править её можно, на документ это не повлияет.
pub fn effective_resources(doc: &Document, page_id: ObjectId) -> Dictionary {
    inherited_attribute(doc, page_id, b"Resources")
        .and_then(|o| deref_dict(doc, &o))
        .unwrap_or_default()
}

/// Регистрирует объект в `/Resources` страницы под указанным именем.
///
/// Наследуемый или общий на несколько страниц словарь ресурсов сначала
/// копируется в саму страницу — иначе правка одной страницы «протекла» бы на
/// все остальные.
pub fn add_page_resource(
    doc: &mut Document,
    page_id: ObjectId,
    category: &str,
    name: &str,
    target: ObjectId,
) -> AppResult<()> {
    let mut resources = effective_resources(doc, page_id);
    let mut bucket = resources
        .get(category.as_bytes())
        .ok()
        .and_then(|o| deref_dict(doc, o))
        .unwrap_or_default();
    bucket.set(name, Object::Reference(target));
    resources.set(category, Object::Dictionary(bucket));
    doc.get_dictionary_mut(page_id)?
        .set("Resources", Object::Dictionary(resources));
    Ok(())
}

/// Подбирает имя ресурса, которого ещё нет на странице (`MPF1`, `MPF2`, …).
pub fn free_resource_name(doc: &Document, page_id: ObjectId, category: &str, prefix: &str) -> String {
    let resources = effective_resources(doc, page_id);
    let bucket = resources
        .get(category.as_bytes())
        .ok()
        .and_then(|o| deref_dict(doc, o))
        .unwrap_or_default();
    for n in 1..10_000u32 {
        let candidate = format!("{prefix}{n}");
        if !bucket.has(candidate.as_bytes()) {
            return candidate;
        }
    }
    format!("{prefix}{}", uuid::Uuid::new_v4().simple())
}

// ---------------------------------------------------------------------------
// Потоки содержимого
// ---------------------------------------------------------------------------

/// Собирает `/Contents` страницы в список идентификаторов потоков.
/// Прямой (не ссылочный) поток по пути превращается в отдельный объект.
fn content_stream_ids(doc: &mut Document, page_id: ObjectId) -> AppResult<Vec<ObjectId>> {
    let contents = match doc.get_dictionary(page_id)?.get(b"Contents") {
        Ok(obj) => obj.clone(),
        Err(_) => return Ok(Vec::new()),
    };

    let mut ids = Vec::new();
    match contents {
        Object::Reference(id) => {
            // Ссылка может указывать и на массив ссылок.
            match doc.get_object(id) {
                Ok(Object::Array(items)) => {
                    let items = items.clone();
                    for item in items {
                        if let Ok(r) = item.as_reference() {
                            ids.push(r);
                        }
                    }
                }
                _ => ids.push(id),
            }
        }
        Object::Array(items) => {
            for item in items {
                match item {
                    Object::Reference(id) => ids.push(id),
                    Object::Stream(stream) => ids.push(doc.add_object(Object::Stream(stream))),
                    _ => {}
                }
            }
        }
        Object::Stream(stream) => ids.push(doc.add_object(Object::Stream(stream))),
        _ => {}
    }
    Ok(ids)
}

/// Оборачивает содержимое страницы: `before` рисуется под исходным содержимым,
/// `after` — поверх него.
///
/// Исходные потоки помещаются между отдельными `q` и `Q`. Это защищает от
/// классической беды: если страница оставила незакрытую трансформацию или
/// обрезку, наши операции не унаследуют испорченное графическое состояние.
pub fn wrap_page_content(
    doc: &mut Document,
    page_id: ObjectId,
    before: Option<Vec<u8>>,
    after: Option<Vec<u8>>,
) -> AppResult<()> {
    wrap_page_content_inner(doc, page_id, before, after.map(|bytes| (bytes, None)))
}

/// То же, но помеченный поток помечается именем — по метке его потом можно
/// найти в содержимом страницы и убрать.
fn wrap_page_content_inner(
    doc: &mut Document,
    page_id: ObjectId,
    before: Option<Vec<u8>>,
    after: Option<(Vec<u8>, Option<String>)>,
) -> AppResult<()> {
    if before.is_none() && after.is_none() {
        return Ok(());
    }
    let existing = content_stream_ids(doc, page_id)?;

    let mut sequence: Vec<Object> = Vec::with_capacity(existing.len() + 4);

    if let Some(bytes) = before {
        let id = doc.add_object(Stream::new(dictionary! {}, sandbox(bytes)));
        sequence.push(Object::Reference(id));
    }

    if !existing.is_empty() {
        let open = doc.add_object(Stream::new(dictionary! {}, b"q\n".to_vec()));
        sequence.push(Object::Reference(open));
        sequence.extend(existing.into_iter().map(Object::Reference));
        let close = doc.add_object(Stream::new(dictionary! {}, b"\nQ\n".to_vec()));
        sequence.push(Object::Reference(close));
    }

    if let Some((bytes, mark)) = after {
        let mut dict = dictionary! {};
        if let Some(mark) = mark {
            dict.set("MPMark", Object::Name(mark.into_bytes()));
        }
        let id = doc.add_object(Stream::new(dict, sandbox(bytes)));
        sequence.push(Object::Reference(id));
    }

    doc.get_dictionary_mut(page_id)?
        .set("Contents", Object::Array(sequence));
    Ok(())
}

fn sandbox(mut bytes: Vec<u8>) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() + 8);
    out.extend_from_slice(b"q\n");
    out.append(&mut bytes);
    out.extend_from_slice(b"\nQ\n");
    out
}

/// Дописать содержимое поверх страницы.
pub fn overlay(doc: &mut Document, page_id: ObjectId, content: Vec<u8>) -> AppResult<()> {
    wrap_page_content(doc, page_id, None, Some(content))
}

/// Дописать содержимое поверх страницы — с меткой.
///
/// Метка нужна, чтобы написанное можно было снять потом: по ней поток
/// находится в содержимом страницы и убирается оттуда.
pub fn overlay_marked(
    doc: &mut Document,
    page_id: ObjectId,
    content: Vec<u8>,
    mark: &str,
) -> AppResult<()> {
    wrap_page_content_inner(
        doc,
        page_id,
        None,
        Some((content, Some(mark.to_string()))),
    )
}

/// Дописать поток содержимого с меткой — в конец, без переобёртки.
///
/// В отличие от [`overlay_marked`], уже записанные потоки не переносятся и не
/// оборачиваются в `q`/`Q` заново: они идут следом, в исходном порядке.
/// Именно этим способом в страницу ложится сразу несколько элементов
/// разметки — каждый своим потоком, чтобы любой из них можно было снять
/// отдельно.
pub fn append_marked(
    doc: &mut Document,
    page_id: ObjectId,
    content: Vec<u8>,
    mark: &str,
) -> AppResult<()> {
    let existing = content_stream_ids(doc, page_id)?;
    let mut sequence: Vec<Object> = existing.into_iter().map(Object::Reference).collect();
    let mut dict = dictionary! {};
    dict.set("MPMark", Object::Name(mark.as_bytes().to_vec()));
    let id = doc.add_object(Stream::new(dict, sandbox(content)));
    sequence.push(Object::Reference(id));
    doc.get_dictionary_mut(page_id)?
        .set("Contents", Object::Array(sequence));
    Ok(())
}

/// Убирает потоки содержимого с указанными метками.
///
/// Возвращает, сколько потоков убрано. Потоки без метки — исходное содержимое
/// страницы — остаются на месте.
pub fn remove_marked(
    doc: &mut Document,
    page_id: ObjectId,
    marks: &[String],
) -> AppResult<usize> {
    let contents = doc.get_dictionary(page_id)?.get(b"Contents").ok().cloned();
    let items: Vec<Object> = match contents {
        Some(Object::Array(items)) => items,
        Some(Object::Reference(id)) => match doc.get_object(id) {
            Ok(Object::Array(items)) => items.to_vec(),
            _ => return Ok(0),
        },
        _ => return Ok(0),
    };
    let mut kept: Vec<Object> = Vec::with_capacity(items.len());
    let mut removed = 0;
    for item in items {
        let id = match item.as_reference() {
            Ok(id) => id,
            Err(_) => {
                kept.push(item);
                continue;
            }
        };
        // Метка лежит в словаре потока, а не в самом объекте: `get_dictionary`
        // на потоке не работает, нужен сам поток.
        let mark = match doc.get_object(id) {
            Ok(Object::Stream(stream)) => stream.dict.get(b"MPMark").ok().cloned(),
            _ => None,
        };
        let mark = match mark {
            Some(Object::Name(name)) => Some(String::from_utf8_lossy(&name).to_string()),
            _ => None,
        };
        match mark {
            Some(mark) if marks.iter().any(|wanted| *wanted == mark) => removed += 1,
            _ => kept.push(item),
        }
    }
    if removed > 0 {
        doc.get_dictionary_mut(page_id)?
            .set("Contents", Object::Array(kept));
    }
    Ok(removed)
}

/// Подложить содержимое под страницу.
pub fn underlay(doc: &mut Document, page_id: ObjectId, content: Vec<u8>) -> AppResult<()> {
    wrap_page_content(doc, page_id, Some(content), None)
}

// ---------------------------------------------------------------------------
// Прозрачность
// ---------------------------------------------------------------------------

/// Создаёт (и регистрирует на странице) состояние прозрачности `/ExtGState`.
pub fn add_alpha_state(
    doc: &mut Document,
    page_id: ObjectId,
    alpha: f32,
) -> AppResult<String> {
    let alpha = alpha.clamp(0.0, 1.0);
    let gs_id = doc.add_object(dictionary! {
        "Type" => "ExtGState",
        "ca" => Object::Real(alpha),
        "CA" => Object::Real(alpha),
        "BM" => "Normal",
    });
    let name = free_resource_name(doc, page_id, "ExtGState", "MPGS");
    add_page_resource(doc, page_id, "ExtGState", &name, gs_id)?;
    Ok(name)
}

// ---------------------------------------------------------------------------
// Метаданные
// ---------------------------------------------------------------------------

pub fn info_dict(doc: &Document) -> Dictionary {
    doc.trailer
        .get(b"Info")
        .ok()
        .and_then(|o| deref_dict(doc, o))
        .unwrap_or_default()
}

pub fn set_info_entry(doc: &mut Document, key: &str, value: Option<&str>) -> AppResult<()> {
    let info_id = match doc.trailer.get(b"Info").ok().and_then(|o| o.as_reference().ok()) {
        Some(id) => id,
        None => {
            let id = doc.add_object(Object::Dictionary(Dictionary::new()));
            doc.trailer.set("Info", Object::Reference(id));
            id
        }
    };
    let dict = doc.get_dictionary_mut(info_id)?;
    match value {
        Some(v) if !v.is_empty() => dict.set(key, text_string(v)),
        _ => {
            dict.remove(key.as_bytes());
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Перенос объектов, закладки и дедупликация ресурсов
// ---------------------------------------------------------------------------

/// Переписывает ссылки внутри объекта по карте соответствия.
///
/// Карта отвечает на вопрос «старый номер → новый». Ссылка, которой в карте
/// нет, остаётся как есть: значит, объект, на который она указывает, не
/// переносился и его номер не менялся.
pub fn rewrite_references(object: &Object, map: &HashMap<ObjectId, ObjectId>) -> Object {
    match object {
        Object::Reference(id) => match map.get(id) {
            Some(new) => Object::Reference(*new),
            None => object.clone(),
        },
        Object::Array(items) => {
            Object::Array(items.iter().map(|item| rewrite_references(item, map)).collect())
        }
        Object::Dictionary(dict) => {
            let mut out = Dictionary::new();
            for (key, value) in dict.iter() {
                out.set(key.clone(), rewrite_references(value, map));
            }
            Object::Dictionary(out)
        }
        Object::Stream(stream) => {
            let mut copy = stream.clone();
            let mut dict = Dictionary::new();
            for (key, value) in stream.dict.iter() {
                dict.set(key.clone(), rewrite_references(value, map));
            }
            copy.dict = dict;
            Object::Stream(copy)
        }
        other => other.clone(),
    }
}

/// Объекты дерева закладок: корень и все его пункты.
///
/// Нужно, чтобы при склейке не тащить в итоговый файл закладки источника:
/// их всё равно собирают заново, уже с новыми адресами страниц.
pub fn outline_ids(doc: &Document) -> HashSet<ObjectId> {
    let mut ids = HashSet::new();
    let Ok(catalog) = doc.catalog() else {
        return ids;
    };
    let Ok(outlines) = catalog.get(b"Outlines") else {
        return ids;
    };
    let Ok(first) = outlines.as_reference() else {
        return ids;
    };
    let mut queue = vec![first];
    while let Some(id) = queue.pop() {
        if !ids.insert(id) {
            continue;
        }
        let Ok(dict) = doc.get_dictionary(id) else {
            continue;
        };
        // `/First` — первый вложенный пункт, `/Next` — следующий сосед.
        for key in [b"First".as_slice(), b"Next"] {
            if let Some(child) = dict.get(key).ok().and_then(|value| value.as_reference().ok()) {
                queue.push(child);
            }
        }
    }
    ids
}

/// Дерево закладок итогового документа.
///
/// Пункты добавляются по одному, соседи связываются сразу же, а корню в
/// конце проставляются `/First`, `/Last` и `/Count`.
pub struct OutlineTree {
    /// Номер корня дерева.
    pub root: ObjectId,
    /// Пункты верхнего уровня — по порядку добавления.
    pub items: Vec<ObjectId>,
}

impl OutlineTree {
    /// Создаёт пустое дерево закладок.
    pub fn new(doc: &mut Document) -> OutlineTree {
        let root = doc.new_object_id();
        doc.set_object(
            root,
            Object::Dictionary(dictionary! {
                "Type" => Object::Name(b"Outlines".to_vec()),
            }),
        );
        OutlineTree {
            root,
            items: Vec::new(),
        }
    }

    /// Добавляет пункт верхнего уровня, ведущий на страницу.
    ///
    /// Название записывается правилами PDF: кириллица уходит в UTF-16BE,
    /// иначе в боковой панели вместо текста будут «кракозябры».
    pub fn add(&mut self, doc: &mut Document, title: &str, page: ObjectId) -> ObjectId {
        let id = doc.new_object_id();
        let mut dict = Dictionary::new();
        dict.set(b"Title".to_vec(), text_string(title));
        dict.set(b"Parent".to_vec(), Object::Reference(self.root));
        dict.set(
            b"Dest".to_vec(),
            Object::Array(vec![
                Object::Reference(page),
                Object::Name(b"Fit".to_vec()),
            ]),
        );
        doc.set_object(id, Object::Dictionary(dict));

        if let Some(previous) = self.items.last().copied() {
            if let Ok(mut dict) = doc.get_dictionary(previous).cloned() {
                dict.set(b"Next".to_vec(), Object::Reference(id));
                doc.set_object(previous, Object::Dictionary(dict));
            }
        }
        self.items.push(id);
        id
    }

    /// Закрывает дерево и возвращает номер корня.
    pub fn finish(self, doc: &mut Document) -> Option<ObjectId> {
        if self.items.is_empty() {
            return None;
        }
        let last = *self.items.last()?;
        let mut dict = doc.get_dictionary(self.root).ok()?.clone();
        dict.set(b"First".to_vec(), Object::Reference(self.items[0]));
        dict.set(b"Last".to_vec(), Object::Reference(last));
        dict.set(b"Count".to_vec(), Object::Integer(self.items.len() as i64));
        doc.set_object(self.root, Object::Dictionary(dict));
        Some(self.root)
    }
}

/// Привязывает вложенные пункты закладок к родителю.
///
/// Список пунктов приходит уже готовым: соседи в нём связаны. Остаётся
/// проставить родителю `/First`, `/Last` и `/Count`.
pub fn link_outline_level(doc: &mut Document, parent: ObjectId, level: &[ObjectId]) {
    let Some(last) = level.last().copied() else {
        return;
    };
    let Ok(mut dict) = doc.get_dictionary(parent).cloned() else {
        return;
    };
    dict.set(b"First".to_vec(), Object::Reference(level[0]));
    dict.set(b"Last".to_vec(), Object::Reference(last));
    dict.set(b"Count".to_vec(), Object::Integer(level.len() as i64));
    doc.set_object(parent, Object::Dictionary(dict));
}

// ---------------------------------------------------------------------------
// Дедупликация ресурсов
// ---------------------------------------------------------------------------

/// Типы словарей, которые хранят ресурсы и потому могут быть слиты.
const RESOURCE_TYPES: [&[u8]; 7] = [
    b"Font",
    b"FontDescriptor",
    b"ExtGState",
    b"Pattern",
    b"Encoding",
    b"CMap",
    b"Halftone",
];

/// Семейства цветовых пространств: их описывает массив, а не словарь.
const COLOR_SPACE_FAMILIES: [&[u8]; 8] = [
    b"ICCBased",
    b"Indexed",
    b"Separation",
    b"DeviceN",
    b"CalRGB",
    b"CalGray",
    b"Lab",
    b"Pattern",
];

/// Разделы словаря ресурсов, в которых лежат ссылки на сами ресурсы.
const RESOURCE_CATEGORIES: [&[u8]; 6] = [
    b"Font",
    b"ExtGState",
    b"ColorSpace",
    b"Pattern",
    b"Shading",
    b"XObject",
];

/// Сливает одинаковые ресурсы документа.
///
/// При склейке нескольких файлов одинаковые шрифты, картинки и профили
/// хранятся в итоговом документе по одному разу на каждый исходник: файл
/// получается тем больше, чем больше исходников. Здесь такие объекты
/// сводятся к одному, ссылки переписываются, лишние объекты убираются.
///
/// Сливаются только ресурсоподобные объекты: потоки (кроме служебных
/// `/XRef` и `/ObjStm`), словари шрифтов, состояний графики, узоров,
/// кодировок и заливок, а также массивы цветовых пространств. Страницы,
/// примечания, поля и пункты закладок не трогаются: у них важна собственная
/// идентичность, а не содержимое.
///
/// Сравнение идёт по структуре: два объекта считаются одинаковыми, если
/// совпадают их словари и содержимое потоков, а ссылки ведут на равные
/// объекты. Поэтому сначала сливаются потоки, а затем словари, которые на
/// них ссылаются, — отсюда несколько проходов.
///
/// Возвращает, сколько объектов убрано.
pub fn dedupe_resources(doc: &mut Document) -> usize {
    let candidates = resource_candidates(doc);
    if candidates.len() < 2 {
        return 0;
    }

    let mut canon: HashMap<ObjectId, ObjectId> = HashMap::new();
    for _ in 0..8 {
        let mut buckets: HashMap<Vec<u8>, ObjectId> = HashMap::new();
        let mut merged = 0usize;
        for id in &candidates {
            if canon.contains_key(id) {
                continue;
            }
            let Some(object) = doc.objects.get(id) else {
                continue;
            };
            let Some(key) = object_key(doc, object, &canon, 0) else {
                continue;
            };
            match buckets.get(&key) {
                Some(target) => {
                    canon.insert(*id, *target);
                    merged += 1;
                }
                None => {
                    buckets.insert(key, *id);
                }
            }
        }
        if merged == 0 {
            break;
        }
    }

    if canon.is_empty() {
        return 0;
    }

    let ids: Vec<ObjectId> = doc.objects.keys().copied().collect();
    for id in ids {
        let Some(object) = doc.objects.get(&id).cloned() else {
            continue;
        };
        if !holds_reference(&object, &canon) {
            continue;
        }
        doc.set_object(id, rewrite_canonical(&object, &canon));
    }

    let removed = canon.len();
    for id in canon.keys() {
        doc.objects.remove(id);
    }
    removed
}

/// Объекты, которые можно сливать: сами ресурсы и всё, что на них ссылается.
fn resource_candidates(doc: &Document) -> Vec<ObjectId> {
    let mut members: HashSet<ObjectId> = HashSet::new();
    let mut visited: HashSet<ObjectId> = HashSet::new();
    for object in doc.objects.values() {
        collect_resource_members(doc, object, &mut members, &mut visited, 0);
    }

    let mut candidates: Vec<ObjectId> = Vec::with_capacity(doc.objects.len());
    for (id, object) in &doc.objects {
        if members.contains(id) || is_resource_object(object) {
            candidates.push(*id);
        }
    }
    candidates.sort_unstable();
    candidates.dedup();
    candidates
}

/// Собирает ссылки на ресурсы из словарей ресурсов.
///
/// Идём по всем объектам документа: словарь ресурсов может лежать на
/// странице, внутри формы, внутри шрифта Type3 или во внешнем виде
/// примечания — у каждого свои ресурсы.
///
/// Объект за ссылкой разворачивается один раз: иначе на документе с длинными
/// цепочками ссылок обход стал бы квадратичным.
fn collect_resource_members(
    doc: &Document,
    object: &Object,
    members: &mut HashSet<ObjectId>,
    visited: &mut HashSet<ObjectId>,
    depth: usize,
) {
    if depth > 32 {
        return;
    }
    match object {
        Object::Array(items) => {
            for item in items {
                if let Object::Reference(id) = item {
                    if !visited.insert(*id) {
                        continue;
                    }
                }
                collect_resource_members(doc, item, members, visited, depth + 1);
            }
        }
        Object::Dictionary(dict) => {
            for (key, value) in dict.iter() {
                if key.as_slice() == b"Resources" {
                    collect_from_resources(doc, value, members);
                    continue;
                }
                if let Object::Reference(id) = value {
                    if !visited.insert(*id) {
                        continue;
                    }
                }
                collect_resource_members(doc, value, members, visited, depth + 1);
            }
        }
        Object::Stream(stream) => {
            collect_resource_members(
                doc,
                &Object::Dictionary(stream.dict.clone()),
                members,
                visited,
                depth + 1,
            );
        }
        _ => {}
    }
}

/// Ресурсы из словаря `/Resources`: по разделам, где лежат сами ресурсы.
fn collect_from_resources(doc: &Document, value: &Object, members: &mut HashSet<ObjectId>) {
    let Some(dict) = deref_dict(doc, value) else {
        return;
    };
    for category in RESOURCE_CATEGORIES {
        let Ok(entry) = dict.get(category) else {
            continue;
        };
        let Some(map) = deref_dict(doc, entry) else {
            continue;
        };
        for (_, member) in map.iter() {
            let Ok(id) = member.as_reference() else {
                continue;
            };
            // Сломанный файл может положить в раздел ресурсов примечание или
            // поле. Их идентичность значима: сливать их нельзя, даже если
            // содержимое совпадает.
            if is_identity_object(doc, id) {
                continue;
            }
            members.insert(id);
        }
    }
}

/// Похож ли объект на примечание, поле или страницу.
fn is_identity_object(doc: &Document, id: ObjectId) -> bool {
    let Ok(object) = doc.get_object(id) else {
        return false;
    };
    let Object::Dictionary(dict) = object else {
        return false;
    };
    if let Some(kind) = dict.get(b"Type").ok().and_then(|value| value.as_name().ok()) {
        return matches!(
            kind,
            b"Annot" | b"Page" | b"Pages" | b"Widget" | b"Outlines" | b"Outline"
        );
    }
    // Без `/Type` ориентируемся на признаки примечания и поля.
    dict.has(b"Popup") || dict.has(b"IRT") || dict.has(b"FT") || dict.has(b"Rect")
}

/// Похож ли объект на ресурс: его можно слить с таким же.
fn is_resource_object(object: &Object) -> bool {
    match object {
        Object::Stream(stream) => {
            // Служебные потоки таблицы ссылок и объектных потоков трогать
            // нельзя: они описывают сам файл.
            !matches!(
                stream.dict.get(b"Type").ok().and_then(|value| value.as_name().ok()),
                Some(name) if name == b"XRef" || name == b"ObjStm"
            )
        }
        Object::Dictionary(dict) => {
            let kind = dict.get(b"Type").ok().and_then(|value| value.as_name().ok());
            RESOURCE_TYPES.contains(&kind.unwrap_or(b""))
                || dict.has(b"ShadingType")
                || dict.has(b"FunctionType")
        }
        Object::Array(items) => match items.first() {
            Some(Object::Name(name)) => COLOR_SPACE_FAMILIES.contains(&name.as_slice()),
            _ => false,
        },
        _ => false,
    }
}

/// Ключ объекта: одинаковые ключи — одинаковые объекты.
///
/// Ключ учитывает словарь, содержимое потока и адреса тех объектов, на
/// которые объект ссылается. Ссылки сравниваются по адресу, а не по
/// содержимому: сначала сливаются те, на кого ссылаются, потом — сами.
fn object_key(
    doc: &Document,
    object: &Object,
    canon: &HashMap<ObjectId, ObjectId>,
    depth: usize,
) -> Option<Vec<u8>> {
    let mut key = Vec::new();
    write_key(doc, object, canon, &mut key, depth)?;
    Some(key)
}

fn write_key(
    doc: &Document,
    object: &Object,
    canon: &HashMap<ObjectId, ObjectId>,
    out: &mut Vec<u8>,
    depth: usize,
) -> Option<()> {
    if depth > 16 {
        return None;
    }
    match object {
        Object::Null => out.push(0),
        Object::Boolean(value) => {
            out.push(1);
            out.push(u8::from(*value));
        }
        Object::Integer(value) => {
            out.push(2);
            out.extend_from_slice(&value.to_le_bytes());
        }
        Object::Real(value) => {
            out.push(3);
            out.extend_from_slice(&value.to_bits().to_le_bytes());
        }
        Object::Name(name) => {
            out.push(4);
            out.extend_from_slice(&(name.len() as u32).to_le_bytes());
            out.extend_from_slice(name);
        }
        Object::String(bytes, _) => {
            out.push(5);
            out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            out.extend_from_slice(bytes);
        }
        Object::Array(items) => {
            out.push(6);
            out.extend_from_slice(&(items.len() as u32).to_le_bytes());
            for item in items {
                write_key(doc, item, canon, out, depth + 1)?;
            }
        }
        Object::Dictionary(dict) => {
            out.push(7);
            // Порядок ключей не меняет смысл словаря — сравниваем без него.
            let mut entries: Vec<(&Vec<u8>, &Object)> = dict.iter().collect();
            entries.sort_by(|left, right| left.0.cmp(right.0));
            out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
            for (key, value) in entries {
                if key.as_slice() == b"Length" {
                    // Длина выводится из содержимого и роли не играет.
                    continue;
                }
                out.extend_from_slice(&(key.len() as u32).to_le_bytes());
                out.extend_from_slice(key);
                write_key(doc, value, canon, out, depth + 1)?;
            }
        }
        Object::Stream(stream) => {
            out.push(8);
            let mut dict = stream.dict.clone();
            dict.remove(b"Length");
            write_key(doc, &Object::Dictionary(dict), canon, out, depth + 1)?;
            let mut hasher = Sha256::new();
            hasher.update(&stream.content);
            out.extend_from_slice(&hasher.finalize());
        }
        Object::Reference(id) => {
            let target = canonical_id(*id, canon);
            // Ссылка на «простое» значение сравнивается как само значение:
            // разные генераторы пишут цветовое пространство и как `/DeviceRGB`,
            // и как ссылку на объект с таким именем, — а картинка одна и та же.
            if let Some(value) = plain_value(doc, target) {
                out.push(9);
                return write_key(doc, &value, canon, out, depth + 1);
            }
            out.push(10);
            out.extend_from_slice(&target.0.to_le_bytes());
            out.extend_from_slice(&target.1.to_le_bytes());
        }
    }
    Some(())
}

/// Адрес объекта после слияния: по цепочке отыскивается конечный.
fn canonical_id(id: ObjectId, canon: &HashMap<ObjectId, ObjectId>) -> ObjectId {
    let mut current = id;
    for _ in 0..32 {
        match canon.get(&current) {
            Some(next) => current = *next,
            None => break,
        }
    }
    current
}

/// Значение за ссылкой — если оно «простое».
///
/// Имя, число, логическое значение или строка: такой объект содержит только
/// значение, и сравнивать его надо по нему самому, а не по адресу.
fn plain_value(doc: &Document, id: ObjectId) -> Option<Object> {
    let object = doc.get_object(id).ok()?;
    match object {
        Object::Boolean(_)
        | Object::Integer(_)
        | Object::Real(_)
        | Object::Name(_)
        | Object::String(_, _) => Some(object.clone()),
        _ => None,
    }
}

/// Есть ли в объекте ссылка на слитый объект.
fn holds_reference(object: &Object, canon: &HashMap<ObjectId, ObjectId>) -> bool {
    match object {
        Object::Reference(id) => canon.contains_key(id),
        Object::Array(items) => items.iter().any(|item| holds_reference(item, canon)),
        Object::Dictionary(dict) => dict.iter().any(|(_, value)| holds_reference(value, canon)),
        Object::Stream(stream) => stream
            .dict
            .iter()
            .any(|(_, value)| holds_reference(value, canon)),
        _ => false,
    }
}

/// Переписывает ссылки на слитые объекты по всему дереву значения.
fn rewrite_canonical(object: &Object, canon: &HashMap<ObjectId, ObjectId>) -> Object {
    match object {
        Object::Reference(id) => Object::Reference(canonical_id(*id, canon)),
        Object::Array(items) => {
            Object::Array(items.iter().map(|item| rewrite_canonical(item, canon)).collect())
        }
        Object::Dictionary(dict) => {
            let mut out = Dictionary::new();
            for (key, value) in dict.iter() {
                out.set(key.clone(), rewrite_canonical(value, canon));
            }
            Object::Dictionary(out)
        }
        Object::Stream(stream) => {
            let mut copy = stream.clone();
            let mut dict = Dictionary::new();
            for (key, value) in stream.dict.iter() {
                dict.set(key.clone(), rewrite_canonical(value, canon));
            }
            copy.dict = dict;
            Object::Stream(copy)
        }
        other => other.clone(),
    }
}

// ---------------------------------------------------------------------------
// Вырезание страниц
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::Stream;

    /// Документ на несколько страниц, у которого размер листа задан на узле
    /// дерева, а не на самих страницах — так делают многие генераторы.
    ///
    /// На последнюю страницу ссылается закладка: её не станет после
    /// вырезания, и ссылка обязана исчезнуть вместе с ней.
    fn документ(страниц: usize) -> Document {
        let mut doc = Document::with_version("1.7");
        let шрифт = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
        });

        let mut листы = Vec::new();
        for номер in 1..=страниц {
            let содержимое = doc.add_object(Stream::new(
                dictionary! {},
                format!("BT /F1 24 Tf 72 700 Td (page {номер}) Tj ET").into_bytes(),
            ));
            листы.push(doc.add_object(dictionary! {
                "Type" => "Page",
                "Resources" => dictionary! {
                    "Font" => dictionary! { "F1" => Object::Reference(шрифт) },
                },
                "Contents" => Object::Reference(содержимое),
            }));
        }

        // Узел дерева: размер листа и общий ресурс заданы здесь.
        let узел = doc.add_object(dictionary! {
            "Type" => "Pages",
            "Count" => Object::Integer(страниц as i64),
            "Kids" => Object::Array(листы.iter().copied().map(Object::Reference).collect()),
            "MediaBox" => vec![0.into(), 0.into(), 400.into(), 500.into()],
        });
        for лист in &листы {
            doc.get_dictionary_mut(*лист)
                .unwrap()
                .set("Parent", Object::Reference(узел));
        }

        // Закладка на последнюю страницу.
        let закладка = doc.add_object(dictionary! {
            "Title" => "Последняя",
            "Dest" => vec![Object::Reference(*листы.last().unwrap()), Object::Name(b"Fit".to_vec())],
        });
        let оглавление = doc.add_object(dictionary! {
            "Type" => "Outlines",
            "First" => Object::Reference(закладка),
            "Last" => Object::Reference(закладка),
            "Count" => 1,
        });

        let каталог = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => Object::Reference(узел),
            "Outlines" => Object::Reference(оглавление),
        });
        doc.trailer.set("Root", Object::Reference(каталог));
        doc
    }

    /// Текст со страницы — им страницы различаются между собой.
    fn текст_страницы(doc: &Document, page_id: ObjectId) -> String {
        let id = doc
            .get_dictionary(page_id)
            .ok()
            .and_then(|d| d.get(b"Contents").ok())
            .and_then(|o| o.as_reference().ok());
        let Some(id) = id else {
            return String::new();
        };
        let Some(Object::Stream(stream)) = doc.get_object(id).ok() else {
            return String::new();
        };
        let bytes = stream.get_plain_content().unwrap_or_default();
        String::from_utf8_lossy(&bytes).to_string()
    }

    fn собирает_ссылки(object: &Object, out: &mut Vec<ObjectId>) {
        match object {
            Object::Reference(id) => out.push(*id),
            Object::Array(array) => {
                for value in array.iter() {
                    собирает_ссылки(value, out);
                }
            }
            Object::Dictionary(dict) => {
                for (_, value) in dict.iter() {
                    собирает_ссылки(value, out);
                }
            }
            Object::Stream(stream) => {
                for (_, value) in stream.dict.iter() {
                    собирает_ссылки(value, out);
                }
            }
            _ => {}
        }
    }

    /// Ссылок на несуществующие объекты быть не должно: такой файл открывают
    /// не все просмотрщики, а ошибка выглядит как «повреждённый документ».
    fn битые_ссылки(doc: &Document) -> Vec<ObjectId> {
        let mut broken = Vec::new();
        for object in doc.objects.values() {
            let mut refs = Vec::new();
            собирает_ссылки(object, &mut refs);
            for id in refs {
                if !doc.objects.contains_key(&id) {
                    broken.push(id);
                }
            }
        }
        broken
    }

    /// Вырезание страниц не должно оставлять документ с битыми ссылками и не
    /// должно терять размер листа, заданный на узле дерева.
    #[test]
    fn вырезание_страниц_сохраняет_размер_и_чинит_ссылки() {
        let mut doc = документ(4);

        let номера: HashSet<u32> = [1u32, 2, 3].into_iter().collect();
        let оставить = page_ids_for(&doc, &номера);
        retain_pages(&mut doc, &оставить).expect("вырезать страницы");

        assert_eq!(page_count(&doc), 3, "остаться должно три страницы");

        // Остались именно те страницы и в том же порядке.
        for (позиция, id) in page_ids(&doc).iter().enumerate() {
            let текст = текст_страницы(&doc, *id);
            assert!(
                текст.contains(&format!("page {}", позиция + 1)),
                "на месте {позиция} ожидалась другая страница: {текст}"
            );
        }

        // Размер был задан на узле дерева — он должен достаться страницам.
        for id in page_ids(&doc) {
            let лист = media_box(&doc, id);
            assert!(
                (лист.width() - 400.0).abs() < 0.01 && (лист.height() - 500.0).abs() < 0.01,
                "страница потеряла размер: {}×{}",
                лист.width(),
                лист.height()
            );
        }

        // Закладка ссылалась на отброшенную страницу — ссылка должна исчезнуть.
        assert!(
            битые_ссылки(&doc).is_empty(),
            "остались ссылки на несуществующие объекты: {:?}",
            битые_ссылки(&doc)
        );
    }

    /// То же самое, но на записанном файле: проверяем, что документ после
    /// вырезания остаётся читаемым и в нём ровно нужные страницы.
    #[test]
    fn вырезанный_документ_читается_и_сохраняет_страницы() {
        let mut doc = документ(4);
        let номера: HashSet<u32> = [2u32, 4].into_iter().collect();
        let оставить = page_ids_for(&doc, &номера);
        retain_pages(&mut doc, &оставить).expect("вырезать страницы");

        let путь = std::env::temp_dir().join(format!("marinpdf-retain-{}.pdf", uuid::Uuid::new_v4()));
        save(&mut doc, &путь).expect("записать документ");

        let заново = load(&путь, None).expect("документ должен открываться");
        assert_eq!(page_count(&заново), 2);
        let тексты: Vec<String> = page_ids(&заново)
            .iter()
            .map(|id| текст_страницы(&заново, *id))
            .collect();
        assert!(
            тексты[0].contains("page 2") && тексты[1].contains("page 4"),
            "страницы перепутались: {тексты:?}"
        );

        let _ = std::fs::remove_file(&путь);
    }

    /// Поток нулевой длины должен исчезнуть вместе со ссылкой на него.
    #[test]
    fn пустые_потоки_удаляются_вместе_со_ссылками() {
        let mut doc = документ(2);
        let пустой = doc.add_object(Stream::new(dictionary! {}, Vec::new()));
        let страница = page_ids(&doc)[0];
        doc.get_dictionary_mut(страница)
            .unwrap()
            .set("Annots", Object::Array(vec![Object::Reference(пустой)]));

        delete_empty_streams(&mut doc);

        assert!(
            doc.get_object(пустой).is_err(),
            "пустой поток должен исчезнуть из документа"
        );
        let осталось = doc
            .get_dictionary(страница)
            .ok()
            .and_then(|d| d.get(b"Annots").ok())
            .and_then(|o| o.as_array().ok())
            .map(|a| a.len())
            .unwrap_or(0);
        assert_eq!(осталось, 0, "ссылка на удалённый поток должна исчезнуть");
    }

    /// Документ, у которого наследуемые атрибуты заданы на корневом узле
    /// дерева: так делают многие генераторы и сканеры. Плюс ссылка с третьей
    /// страницы на четвёртую и две закладки — на первую и на четвёртую.
    fn документ_с_наследованием() -> (Document, Vec<ObjectId>) {
        let mut doc = Document::with_version("1.7");
        let шрифт = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Helvetica",
        });

        let mut листы = Vec::new();
        for номер in 1..=4u32 {
            let содержимое = doc.add_object(Stream::new(
                dictionary! {},
                format!("BT /F1 24 Tf 72 700 Td (page {номер}) Tj ET").into_bytes(),
            ));
            листы.push(doc.add_object(dictionary! {
                "Type" => "Page",
                "Contents" => Object::Reference(содержимое),
            }));
        }

        // Ссылка с третьей страницы на четвёртую: та страница может остаться
        // позади, и ссылка тогда обязана исчезнуть.
        let ссылка = doc.add_object(dictionary! {
            "Type" => "Annot",
            "Subtype" => "Link",
            "Rect" => vec![0.into(), 0.into(), 10.into(), 10.into()],
            "Dest" => vec![Object::Reference(листы[3]), Object::Name(b"Fit".to_vec())],
        });
        doc.get_dictionary_mut(листы[2])
            .unwrap()
            .set("Annots", Object::Array(vec![Object::Reference(ссылка)]));

        // Узел дерева: размер листа, обрезка, общий ресурс и поворот.
        let узел = doc.add_object(dictionary! {
            "Type" => "Pages",
            "Count" => Object::Integer(4),
            "Kids" => Object::Array(листы.iter().copied().map(Object::Reference).collect()),
            "MediaBox" => vec![0.into(), 0.into(), 400.into(), 500.into()],
            "CropBox" => vec![10.into(), 10.into(), 390.into(), 490.into()],
            "Resources" => dictionary! {
                "Font" => dictionary! { "F1" => Object::Reference(шрифт) },
            },
            "Rotate" => 90,
        });
        for лист in &листы {
            doc.get_dictionary_mut(*лист)
                .unwrap()
                .set("Parent", Object::Reference(узел));
        }

        // Закладки: одна на первую страницу, вторая на четвёртую.
        let закладка_1 = doc.add_object(dictionary! {
            "Title" => Object::String(b"First".to_vec(), lopdf::StringFormat::Literal),
            "Dest" => vec![Object::Reference(листы[0]), Object::Name(b"Fit".to_vec())],
        });
        let закладка_2 = doc.add_object(dictionary! {
            "Title" => Object::String(b"Fourth".to_vec(), lopdf::StringFormat::Literal),
            "Dest" => vec![Object::Reference(листы[3]), Object::Name(b"Fit".to_vec())],
        });
        doc.get_dictionary_mut(закладка_1)
            .unwrap()
            .set("Next", Object::Reference(закладка_2));
        doc.get_dictionary_mut(закладка_2)
            .unwrap()
            .set("Prev", Object::Reference(закладка_1));

        let оглавление = doc.add_object(dictionary! {
            "Type" => "Outlines",
            "First" => Object::Reference(закладка_1),
            "Last" => Object::Reference(закладка_2),
            "Count" => 2,
        });

        let каталог = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => Object::Reference(узел),
            "Outlines" => Object::Reference(оглавление),
        });
        doc.trailer.set("Root", Object::Reference(каталог));

        let инфо = doc.add_object(dictionary! { "Title" => "Книга" });
        doc.trailer.set("Info", Object::Reference(инфо));
        (doc, листы)
    }

    /// Вырезание страниц не должно терять наследуемые атрибуты: размер листа,
    /// обрезку, общие ресурсы и поворот. Они заданы на узле дерева, и после
    /// перестройки дерева страница обязана знать их сама.
    #[test]
    fn вырезание_сохраняет_наследуемые_атрибуты() {
        let (mut doc, _) = документ_с_наследованием();
        let номера: HashSet<u32> = [1u32, 2].into_iter().collect();
        let оставить = page_ids_for(&doc, &номера);
        retain_pages(&mut doc, &оставить).expect("вырезать страницы");

        for id in page_ids(&doc) {
            let dict = doc.get_dictionary(id).expect("словарь страницы");
            assert!(dict.has(b"MediaBox"), "размер листа должен перейти на страницу");
            assert!(dict.has(b"CropBox"), "обрезка должна перейти на страницу");
            assert!(dict.has(b"Resources"), "ресурсы должны перейти на страницу");
            assert!(dict.has(b"Rotate"), "поворот должен перейти на страницу");
        }

        // И значения после переноса должны быть верными.
        let id = page_ids(&doc)[0];
        let лист = media_box(&doc, id);
        assert!(
            (лист.width() - 400.0).abs() < 0.01 && (лист.height() - 500.0).abs() < 0.01,
            "страница потеряла размер: {}×{}",
            лист.width(),
            лист.height()
        );
        let обрезка = page_box(&doc, id, b"CropBox").expect("обрезка");
        assert!(
            (обрезка.width() - 380.0).abs() < 0.01 && (обрезка.height() - 480.0).abs() < 0.01,
            "страница потеряла обрезку: {}×{}",
            обрезка.width(),
            обрезка.height()
        );
        assert_eq!(page_rotation(&doc, id), 90, "страница потеряла поворот");
        assert!(
            битые_ссылки(&doc).is_empty(),
            "остались ссылки на несуществующие объекты: {:?}",
            битые_ссылки(&doc)
        );
    }

    /// Импорт страниц сохраняет наследуемые атрибуты: иначе лист вышел бы
    /// пустым или перевёрнутым.
    #[test]
    fn импорт_сохраняет_наследуемые_атрибуты() {
        let (doc, листы) = документ_с_наследованием();
        let новый = import_pages(&doc, &[листы[0], листы[1]]).expect("импортировать страницы");

        assert_eq!(page_count(&новый), 2, "в новом документе должно быть две страницы");
        for id in page_ids(&новый) {
            let dict = новый.get_dictionary(id).expect("словарь страницы");
            assert!(dict.has(b"MediaBox"), "размер листа должен перейти на страницу");
            assert!(dict.has(b"CropBox"), "обрезка должна перейти на страницу");
            assert!(dict.has(b"Resources"), "ресурсы должны перейти на страницу");
            assert!(dict.has(b"Rotate"), "поворот должен перейти на страницу");
        }

        let id = page_ids(&новый)[0];
        let лист = media_box(&новый, id);
        assert!(
            (лист.width() - 400.0).abs() < 0.01 && (лист.height() - 500.0).abs() < 0.01,
            "страница потеряла размер: {}×{}",
            лист.width(),
            лист.height()
        );
        assert_eq!(page_rotation(&новый, id), 90, "страница потеряла поворот");
    }

    /// Общий ресурс (шрифт на всех страницах) копируется один раз, а не по
    /// разу на страницу: иначе файл распухал бы в разы.
    #[test]
    fn общие_ресурсы_копируются_один_раз() {
        let (doc, листы) = документ_с_наследованием();
        let новый = import_pages(&doc, &[листы[0], листы[1], листы[2]])
            .expect("импортировать страницы");

        let шрифты: Vec<ObjectId> = новый
            .objects
            .iter()
            .filter(|(_, объект)| {
                matches!(объект, Object::Dictionary(d)
                    if d.get(b"BaseFont").ok().and_then(|v| v.as_name().ok())
                        == Some(b"Helvetica".as_slice()))
            })
            .map(|(id, _)| *id)
            .collect();
        assert_eq!(
            шрифты.len(),
            1,
            "шрифт должен скопироваться один раз, а не по разу на страницу"
        );
    }

    /// В новом документе не должно остаться ссылок ни на пустые объекты, ни на
    /// страницы, которые остались позади.
    #[test]
    fn импорт_не_оставляет_битых_ссылок() {
        let (doc, листы) = документ_с_наследованием();
        // Третья страница со ссылкой на четвёртую: четвёртая не переносится.
        let новый = import_pages(&doc, &[листы[0], листы[1], листы[2]])
            .expect("импортировать страницы");

        assert!(
            битые_ссылки(&новый).is_empty(),
            "остались ссылки на несуществующие объекты: {:?}",
            битые_ссылки(&новый)
        );

        // Содержимое четвёртой страницы не должно было прийти вместе с
        // третьей: ушедшая страница не тянет за собой остальной документ.
        let mut содержимое = Vec::new();
        for (_, объект) in &новый.objects {
            if let Object::Stream(поток) = объект {
                содержимое.extend_from_slice(&поток.content);
            }
        }
        let содержимое = String::from_utf8_lossy(&содержимое);
        assert!(
            !содержимое.contains("page 4"),
            "содержимое оставшейся страницы попало в новый документ"
        );

        // Ссылка остаётся на месте, но без назначения: четвёртой страницы в
        // новом документе нет.
        let третья = page_ids(&новый)[2];
        let примечания = новый
            .get_dictionary(третья)
            .ok()
            .and_then(|d| d.get(b"Annots").ok())
            .and_then(|o| o.as_array().ok())
            .map(|a| a.len())
            .unwrap_or(0);
        assert_eq!(примечания, 1, "примечание должно остаться на странице");
        let ссылка = новый
            .get_dictionary(третья)
            .unwrap()
            .get(b"Annots")
            .unwrap()
            .as_array()
            .unwrap()[0]
            .as_reference()
            .unwrap();
        assert!(
            новый.get_dictionary(ссылка).unwrap().get(b"Dest").is_err(),
            "назначение на оставшуюся страницу должно исчезнуть"
        );
    }

    /// Закладки переносятся только те, что ведут на страницы своей группы.
    #[test]
    fn закладки_остаются_только_для_своей_группы() {
        let (doc, листы) = документ_с_наследованием();
        let новый = import_pages(&doc, &[листы[0], листы[1]]).expect("импортировать страницы");

        let каталог = новый.catalog().expect("каталог");
        let оглавление = каталог.get(b"Outlines").expect("оглавление должно быть");
        let id = оглавление.as_reference().expect("ссылка на оглавление");
        let первый = новый
            .get_dictionary(id)
            .unwrap()
            .get(b"First")
            .unwrap()
            .as_reference()
            .unwrap();

        let пункт = новый.get_dictionary(первый).unwrap();
        let название = пункт.get(b"Title").unwrap();
        assert!(
            matches!(название, Object::String(bytes, _) if bytes == b"First"),
            "осталась не та закладка: {название:?}"
        );
        assert!(
            пункт.get(b"Next").is_err(),
            "закладка на оставшуюся страницу не должна переноситься"
        );
    }

    /// Имена XObject-ов в словаре ресурсов страницы.
    fn имена_xobject(док: &Document, ресурсы: &Object) -> Vec<String> {
        let словарь = match ресурсы {
            Object::Reference(id) => док.get_dictionary(*id).cloned().unwrap_or_default(),
            Object::Dictionary(d) => d.clone(),
            _ => Dictionary::new(),
        };
        let xobject = match словарь.get(b"XObject") {
            Ok(Object::Reference(id)) => док.get_dictionary(*id).cloned().unwrap_or_default(),
            Ok(Object::Dictionary(d)) => d.clone(),
            _ => Dictionary::new(),
        };
        let mut имена: Vec<String> = xobject
            .iter()
            .map(|(name, _)| String::from_utf8_lossy(name).to_string())
            .collect();
        имена.sort();
        имена
    }

    /// Общий словарь ресурсов не должен тащить в каждую часть то, чего она не
    /// рисует: иначе части после разделения весят как вся книга.
    #[test]
    fn неиспользуемые_ресурсы_выбрасываются() {
        let mut doc = Document::with_version("1.7");
        let mut картинки = Vec::new();
        for _ in 0..3 {
            картинки.push(doc.add_object(Stream::new(
                dictionary! {
                    "Type" => "XObject",
                    "Subtype" => "Image",
                    "Width" => 1,
                    "Height" => 1,
                },
                vec![0; 4],
            )));
        }
        let ресурсы = doc.add_object(dictionary! {
            "XObject" => dictionary! {
                "Im1" => Object::Reference(картинки[0]),
                "Im2" => Object::Reference(картинки[1]),
                "Im3" => Object::Reference(картинки[2]),
            },
        });
        // Первая страница рисует Im1, вторая — Im2. Словарь ресурсов общий.
        let содержимое_1 = doc.add_object(Stream::new(
            dictionary! {},
            b"q 10 0 0 10 0 0 cm /Im1 Do Q".to_vec(),
        ));
        let содержимое_2 = doc.add_object(Stream::new(
            dictionary! {},
            b"q 10 0 0 10 0 0 cm /Im2 Do Q".to_vec(),
        ));
        let лист_1 = doc.add_object(dictionary! {
            "Type" => "Page",
            "MediaBox" => vec![0.into(), 0.into(), 100.into(), 100.into()],
            "Resources" => Object::Reference(ресурсы),
            "Contents" => Object::Reference(содержимое_1),
        });
        let лист_2 = doc.add_object(dictionary! {
            "Type" => "Page",
            "MediaBox" => vec![0.into(), 0.into(), 100.into(), 100.into()],
            "Resources" => Object::Reference(ресурсы),
            "Contents" => Object::Reference(содержимое_2),
        });
        let узел = doc.add_object(dictionary! {
            "Type" => "Pages",
            "Count" => 2,
            "Kids" => Object::Array(vec![Object::Reference(лист_1), Object::Reference(лист_2)]),
        });
        for лист in [лист_1, лист_2] {
            doc.get_dictionary_mut(лист)
                .unwrap()
                .set("Parent", Object::Reference(узел));
        }
        let каталог = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => Object::Reference(узел),
        });
        doc.trailer.set("Root", Object::Reference(каталог));

        // Переносим только первую страницу: она рисует одну картинку из трёх.
        let новый = import_pages(&doc, &[лист_1]).expect("импортировать страницу");
        let id = page_ids(&новый)[0];
        let ресурсы = новый.get_dictionary(id).unwrap().get(b"Resources").unwrap().clone();
        let имена = имена_xobject(&новый, &ресурсы);
        assert_eq!(имена, vec!["Im1".to_string()], "лишние картинки должны выпасть");
    }

    /// Импортированный документ должен записываться и открываться заново.
    #[test]
    fn импортированный_документ_читается_и_сохраняет_страницы() {
        let (doc, листы) = документ_с_наследованием();
        let mut новый = import_pages(&doc, &[листы[0], листы[2]]).expect("импортировать страницы");

        let путь = std::env::temp_dir().join(format!("marinpdf-import-{}.pdf", uuid::Uuid::new_v4()));
        save(&mut новый, &путь).expect("записать документ");

        let заново = load(&путь, None).expect("документ должен открываться");
        assert_eq!(page_count(&заново), 2);
        let тексты: Vec<String> = page_ids(&заново)
            .iter()
            .map(|id| текст_страницы(&заново, *id))
            .collect();
        assert!(
            тексты[0].contains("page 1") && тексты[1].contains("page 3"),
            "страницы перепутались: {тексты:?}"
        );

        let _ = std::fs::remove_file(&путь);
    }

    // -----------------------------------------------------------------------
    // Дедупликация ресурсов
    // -----------------------------------------------------------------------

    /// Документ с двумя страницами, у которых одинаковые шрифты и одинаковые
    /// картинки, но разные номера объектов: так выглядит результат склейки
    /// двух однотипных файлов.
    fn документ_с_дублями() -> (Document, Vec<ObjectId>) {
        let mut doc = Document::with_version("1.7");
        let mut листы = Vec::new();
        for _ in 0..2 {
            let файл = doc.add_object(Stream::new(dictionary! {}, b"font-bytes".to_vec()));
            let дескриптор = doc.add_object(dictionary! {
                "Type" => "FontDescriptor",
                "FontFile2" => Object::Reference(файл),
            });
            let шрифт = doc.add_object(dictionary! {
                "Type" => "Font",
                "Subtype" => "Type1",
                "BaseFont" => "Helvetica",
                "FontDescriptor" => Object::Reference(дескриптор),
            });
            let картинка = doc.add_object(Stream::new(
                dictionary! { "Type" => "XObject", "Subtype" => "Image" },
                b"pixels".to_vec(),
            ));
            листы.push(doc.add_object(dictionary! {
                "Type" => "Page",
                "MediaBox" => vec![0.into(), 0.into(), 400.into(), 500.into()],
                "Resources" => dictionary! {
                    "Font" => dictionary! { "F1" => Object::Reference(шрифт) },
                    "XObject" => dictionary! { "Im1" => Object::Reference(картинка) },
                },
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
        let каталог = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => Object::Reference(узел),
        });
        doc.trailer.set("Root", Object::Reference(каталог));
        (doc, листы)
    }

    /// Ресурс страницы по разделу и имени: так его ищут в словаре.
    fn ресурс(doc: &Document, page_id: ObjectId, category: &str, name: &str) -> Option<ObjectId> {
        let страница = doc.get_dictionary(page_id).ok()?;
        let ресурсы = страница.get(b"Resources").ok()?;
        let словарь = match ресурсы {
            Object::Reference(id) => doc.get_dictionary(*id).ok()?.clone(),
            Object::Dictionary(dict) => dict.clone(),
            _ => return None,
        };
        let раздел = словарь.get(category.as_bytes()).ok()?;
        let карта = match раздел {
            Object::Reference(id) => doc.get_dictionary(*id).ok()?.clone(),
            Object::Dictionary(dict) => dict.clone(),
            _ => return None,
        };
        карта.get(name.as_bytes()).ok()?.as_reference().ok()
    }

    /// Одинаковые шрифты и картинки хранятся в документе один раз: иначе
    /// склейка нескольких однотипных файлов даёт файл во столько раз
    /// тяжелее, сколько их было.
    #[test]
    fn дедупликация_сливает_одинаковые_ресурсы() {
        let (mut doc, листы) = документ_с_дублями();

        let убрано = dedupe_resources(&mut doc);
        assert_eq!(убрано, 4, "слияны должны быть файлы шрифтов, картинки и словари");

        let первый = ресурс(&doc, листы[0], "Font", "F1");
        let второй = ресурс(&doc, листы[1], "Font", "F1");
        assert_eq!(первый, второй, "оба листа должны смотреть на один шрифт");

        let картинка_1 = ресурс(&doc, листы[0], "XObject", "Im1");
        let картинка_2 = ресурс(&doc, листы[1], "XObject", "Im1");
        assert_eq!(картинка_1, картинка_2, "одинаковые картинки должны слиться");

        // Ссылок на удалённые объекты быть не должно.
        assert!(
            битые_ссылки(&doc).is_empty(),
            "остались ссылки на удалённые объекты"
        );
    }

    /// Страницы и примечания сливать нельзя: у них важна собственная
    /// идентичность, а не содержимое. Два одинаковых примечания остаются
    /// двумя.
    #[test]
    fn дедупликация_не_трогает_страницы_и_примечания() {
        let (mut doc, листы) = документ_с_дублями();
        let mut примечания = Vec::new();
        for лист in &листы {
            let примечание = doc.add_object(dictionary! {
                "Type" => "Annot",
                "Subtype" => "Text",
                "Rect" => vec![0.into(), 0.into(), 10.into(), 10.into()],
            });
            doc.get_dictionary_mut(*лист)
                .unwrap()
                .set("Annots", Object::Array(vec![Object::Reference(примечание)]));
            примечания.push(примечание);
        }

        dedupe_resources(&mut doc);

        assert!(
            doc.objects.contains_key(&листы[0]) && doc.objects.contains_key(&листы[1]),
            "страницы должны остаться на месте"
        );
        assert!(
            doc.objects.contains_key(&примечания[0]) && doc.objects.contains_key(&примечания[1]),
            "мечания должны остаться на месте"
        );
        assert_ne!(
            примечания[0], примечания[1],
            "одинаковые примечания не должны сливаться"
        );
    }

    /// Два разных шрифта сливать нельзя: basefont у них разный.
    #[test]
    fn дедупликация_различает_разные_шрифты() {
        let (mut doc, листы) = документ_с_дублями();
        let другой = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => "Times",
        });
        doc.get_dictionary_mut(листы[1])
            .unwrap()
            .set(
                "Resources",
                dictionary! {
                    "Font" => dictionary! { "F1" => Object::Reference(другой) },
                },
            );

        dedupe_resources(&mut doc);

        let первый = ресурс(&doc, листы[0], "Font", "F1");
        let второй = ресурс(&doc, листы[1], "Font", "F1");
        assert_ne!(первый, второй, "шрифты с разным именем не должны слиться");
    }

    // -----------------------------------------------------------------------
    // Формат записи: объектные потоки и поток ссылок
    // -----------------------------------------------------------------------

    /// Есть ли в файле фрагмент байтов.
    fn есть(файл: &[u8], фрагмент: &[u8]) -> bool {
        файл
            .windows(фрагмент.len())
            .any(|окно| окно == фрагмент)
    }

    /// Временный путь для файла проверки.
    fn временный(имя: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("marinpdf-{имя}-{}.pdf", uuid::Uuid::new_v4()))
    }

    /// Запись должна уходить в современный формат: мелкие объекты — в общие
    /// объектные потоки, ссылки — в поток, а не в классическую таблицу.
    #[test]
    fn сохранение_пишет_объектные_потоки() {
        let mut doc = документ(4);
        let путь = временный("objstm");
        save(&mut doc, &путь).expect("записать документ");

        let файл = std::fs::read(&путь).expect("прочитать файл");
        assert!(есть(&файл, b"/ObjStm"), "в файле должен быть объектный поток");
        assert!(есть(&файл, b"/XRef"), "ссылки должны быть потоком");
        assert!(
            !есть(&файл, b"\nxref\n"),
            "классической таблицы ссылок быть не должно"
        );

        let _ = std::fs::remove_file(&путь);
    }

    /// Документ, записанный в объектные потоки, должен открываться и читаться
    /// как обычный: страницы на месте, текст на месте. И перезапись поверх —
    /// тоже: второй проход не должен развалить файл.
    #[test]
    fn документ_с_объектными_потоками_читается_и_переписывается() {
        let mut doc = документ(3);
        let путь = временный("objstm-rt");
        save(&mut doc, &путь).expect("записать документ");

        let заново = load(&путь, None).expect("документ должен открываться");
        assert_eq!(page_count(&заново), 3);
        let тексты: Vec<String> = page_ids(&заново)
            .iter()
            .map(|id| текст_страницы(&заново, *id))
            .collect();
        assert!(
            тексты
                .iter()
                .enumerate()
                .all(|(номер, текст)| текст.contains(&format!("page {}", номер + 1))),
            "страницы перепутались: {тексты:?}"
        );

        let второй = временный("objstm-rt2");
        let mut заново = заново;
        save(&mut заново, &второй).expect("перезаписать документ");
        let третий = load(&второй, None).expect("перезаписанный документ должен открываться");
        assert_eq!(page_count(&третий), 3);

        let _ = std::fs::remove_file(&путь);
        let _ = std::fs::remove_file(&второй);
    }

    /// На маленьком документе объектные потоки стоят нескольких сотен байт:
    /// выигрыша тут нет, но и катастрофы быть не должно — файл остаётся
    /// маленьким и рабочим.
    #[test]
    fn маленький_документ_не_раздувается() {
        let mut doc = документ(2);
        let путь = временный("objstm-small");
        save(&mut doc, &путь).expect("записать документ");

        let размер = std::fs::metadata(&путь).expect("размер файла").len();
        assert!(
            размер < 4096,
            "двухстраничный документ не должен раздуться: {размер} байт"
        );

        let заново = load(&путь, None).expect("документ должен открываться");
        assert_eq!(page_count(&заново), 2);

        let _ = std::fs::remove_file(&путь);
    }
}
