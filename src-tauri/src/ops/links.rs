//! Гиперссылки: показать, открыть, создать, удалить.
//!
//! ## Почему ссылки не работали
//!
//! Страница показывается растром, а поверх лежит только текстовый слой. Ссылка
//! в PDF — это аннотация `/Link` с рамкой и действием, и в картинку она не
//! попадает вовсе: щёлкать было не по чему. Теперь просмотрщик получает рамки
//! ссылок вместе с текстовым слоем ([`page_links`]) и кладёт поверх страницы
//! прозрачные кнопки.
//!
//! ## Два вида ссылок
//!
//! * **Записанные** — аннотации `/Link` в файле. Их читает PDFium вместе с
//!   действием: адрес (`/URI`) или страница этого же документа (`/GoTo`,
//!   `/Dest`, в том числе именованное место назначения).
//! * **Угаданные** — адреса, набранные в тексте без аннотации: `https://…`,
//!   `www.…`, почта. Их кликабельными делают все читалки, и отсутствие этого у
//!   нас выглядело бы поломкой. В файл они не пишутся, пока человек не попросит
//!   ([`autolink`]).
//!
//! Адрес, перенесённый на следующую строку, — один адрес: «…/1382-4376-2026-»
//! и «36-2-7-24» собираются вместе, и под ссылкой лежат обе части. Для этого
//! страница собирается в блоки — строки, идущие одна под другой в одной
//! колонке, — а в блоке адрес ищет крейт `linkify`: он умеет и находить
//! границы ссылки, и отрезать от неё хвостовую точку.
//!
//! ## Что открывается
//!
//! Только `http`, `https` и `mailto` ([`is_safe_uri`]). Аннотация может
//! указывать на что угодно — `file:///…/программа.exe`, `javascript:`, схему
//! чужого приложения, — и открыть такое по щелчку значило бы запустить чужой
//! код руками человека, который просто листал документ.
//!
//! ## Координаты
//!
//! Рамки PDFium — в собственном пространстве страницы, без `/Rotate`, как и
//! рамки символов. На экран их переводит та же функция, что и текстовый слой
//! (`info::page_text_layer`), а с экрана в файл — та же, что и разметку
//! (`annotate::rect_to_pdf`). Третьего пересчёта быть не должно: ровно на
//! таком расхождении уже уезжали разметка и текстовый слой.

use std::path::Path;

use linkify::{LinkFinder, LinkKind};
use lopdf::{dictionary, Document, Object, ObjectId};
use pdfium_render::prelude::*;
use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};
use crate::ops::annotate::{rect_to_pdf, MarkupRect};
use crate::ops::info::{self, PageDisplay, TextLine};
use crate::ops::{OpOutcome, SourceRef, Timer};
use crate::pdfdoc::{self, Rect};
use crate::util;

/// Куда ведёт ссылка.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum LinkTarget {
    /// Адрес в интернете или почта.
    Uri { uri: String },
    /// Страница этого же документа, с единицы.
    Page {
        page: u32,
        /// Точка на странице: пункты от её верхнего края.
        ///
        /// Назначение умеет указывать и на конкретное место — рисунок, таблицу,
        /// строку. Без точки страница открывается с начала, и человек ищет
        /// нужное место сам.
        #[serde(default)]
        top: Option<f32>,
    },
}

/// Точка назначения в собственных координатах целевой страницы.
enum Point {
    /// Точка целиком: (x, y) — режим XYZ.
    At(f32, f32),
    /// Только верхний край страницы: y — режим FitH.
    Top(f32),
}

/// Ссылка на странице — в координатах экрана, как строки текстового слоя.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PageLinkBox {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
    pub target: LinkTarget,
    /// Записана в файл аннотацией. Угаданную по тексту удалять нечего.
    pub stored: bool,
}

/// Можно ли открыть адрес по щелчку.
pub fn is_safe_uri(uri: &str) -> bool {
    let lower = uri.trim().to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:")
}

/// Ссылка, угаданная по тексту.
///
/// Адрес переносится на следующую строку, и тогда он лежит сразу на двух
/// рамках: обе под ссылкой, обе открывают один адрес.
struct Guessed {
    /// Рамки частей адреса.
    rects: Vec<Rect>,
    /// Адрес целиком.
    uri: String,
}

/// Слово в собранном тексте блока: где оно начинается, где кончается и где
/// оно лежит на странице.
struct Piece {
    /// Начало слова в тексте блока.
    start: usize,
    /// Конец слова в тексте блока.
    end: usize,
    /// Рамка слова на странице.
    rect: Rect,
}

/// Блок текста: строки, склеенные по координатам.
struct Block {
    /// Собранный текст блока.
    text: String,
    /// Слова блока и их места в тексте.
    pieces: Vec<Piece>,
}

/// Слово без окружающей пунктуации.
///
/// Скобка, кавычка и точка в конце предложения — не часть адреса.
fn trim_punctuation(word: &str) -> &str {
    word.trim_start_matches(['(', '[', '<', '«', '"', '\'', '“'])
        .trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '>', '»', '"', '\'', '”'])
}

/// Ищет адреса и почту в тексте.
///
/// Схема у адреса обязательна, кроме «www.»: без схемы крейт находит и голые
/// домены («example.com»), а таких слов в статье десятки, и каждое стало бы
/// лишней ссылкой. Поэтому схему делаем необязательной, а домены без схемы
/// отсекаем сами — так «www.» находит крейт, а не наш разбор.
fn finder() -> LinkFinder {
    let mut finder = LinkFinder::new();
    finder.url_must_have_scheme(false);
    finder
}

/// Адрес из найденной ссылки. `None`, если открывать нечего.
fn uri_of(text: &str, kind: &LinkKind) -> Option<String> {
    match kind {
        LinkKind::Email => Some(format!("mailto:{text}")),
        LinkKind::Url => {
            let lower = text.to_ascii_lowercase();
            if lower.starts_with("http://") || lower.starts_with("https://") {
                Some(text.to_string())
            } else if lower.starts_with("www.") {
                Some(format!("https://{text}"))
            } else {
                // Голый домен без схемы — «example.com». Таких слов в тексте
                // много, и ошибка тут стоит лишней рамки под каждым из них.
                None
            }
        }
        // Видов у ссылки может быть больше: незнакомый вид — не адрес.
        _ => None,
    }
}

/// Собирает страницу в блоки текста.
///
/// Блок — это абзац: строки, идущие одна под другой в одной колонке. Склейка
/// нужна для адреса, разорванного переносом строки: в блоке он снова целый,
/// и крейт находит его целиком.
///
/// Порядок строк в файле не обязателен: PDFium отдаёт их как попало, а в
/// статье с двумя колонками строки колонок идут вперемешку. Поэтому строка
/// ищет себе блок сама — по вертикали и по горизонтали, а не по месту в
/// списке.
fn blocks(lines: &[TextLine]) -> Vec<Block> {
    let mut groups: Vec<Vec<&TextLine>> = Vec::new();
    for line in lines {
        let mut placed = false;
        for group in groups.iter_mut() {
            let last = group[group.len() - 1];
            if continues_block(last, line, span_of(group)) {
                group.push(line);
                placed = true;
                break;
            }
        }
        if !placed {
            groups.push(vec![line]);
        }
    }
    groups
        .iter()
        .map(|group| build_block(group))
        .collect()
}

/// Горизонтальный размах строк блока: по нему видно, что строка из той же
/// колонки.
fn span_of(group: &[&TextLine]) -> (f32, f32) {
    let mut span = (f32::MAX, f32::MIN);
    for line in group {
        span.0 = span.0.min(line.rect.x0);
        span.1 = span.1.max(line.rect.x1);
    }
    span
}

/// Продолжает ли строка текущий блок.
///
/// Строка ниже предыдущей, недалеко от неё и в той же колонке.
fn continues_block(previous: &TextLine, line: &TextLine, span: (f32, f32)) -> bool {
    // Ниже предыдущей: в PDF координата растёт вверх, и у строки под другой
    // строкой низ ниже.
    if line.rect.y0 >= previous.rect.y0 {
        return false;
    }
    // Недалеко: промежуток не больше межстрочного интервала.
    let height = (previous.rect.y1 - previous.rect.y0).max(8.0);
    if previous.rect.y0 - line.rect.y1 > height * 1.6 + 4.0 {
        return false;
    }
    // Та же колонка: строки перекрываются по горизонтали.
    line.rect.x0 < span.1 && line.rect.x1 > span.0
}

/// Собирает блок в текст и запоминает, где в нём каждое слово.
fn build_block(lines: &[&TextLine]) -> Block {
    let mut text = String::new();
    let mut pieces: Vec<Piece> = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        if index > 0 && !joins_address(lines, index, &text) {
            // Обычный разрыв строки — между словами пробел.
            text.push(' ');
        }
        for (position, word) in line.words.iter().enumerate() {
            if position > 0 {
                let previous = &line.words[position - 1];
                // Слово от другого — пробел; щель без пробела — часть слова.
                let size = previous.font_size.max(word.font_size);
                if word.rect.x0 - previous.rect.x1 > size * 0.25 {
                    text.push(' ');
                }
            }
            let start = text.len();
            text.push_str(&word.text);
            pieces.push(Piece {
                start,
                end: text.len(),
                rect: word.rect,
            });
        }
    }
    Block { text, pieces }
}

/// Склеиваются ли строки в один адрес.
///
/// Адрес, разорванный переносом строки, кончается дефисом: «…/1382-4376-2026-»
/// и «36-2-7-24» — это один адрес. Склейка разрешена, когда строка кончается
/// знаком, после которого адрес кончиться не может, а следующая строка
/// начинается с куска адреса.
fn joins_address(lines: &[&TextLine], index: usize, text: &str) -> bool {
    let previous = &lines[index - 1];
    let next = &lines[index];
    // Знак, после которого адрес кончиться не может.
    let last = previous.words.last().and_then(|word| word.text.chars().last());
    if !matches!(
        last,
        Some('-' | '/' | '_' | '=' | '&' | '?' | '%' | '+' | '#')
    ) {
        return false;
    }
    // Текст кончается внутри адреса: иначе это обычный дефис в конце фразы.
    if !ends_inside_address(text) {
        return false;
    }
    // Следующая строка начинается с куска адреса.
    next.words
        .first()
        .map(|word| looks_like_address_part(trim_punctuation(&word.text)))
        .unwrap_or(false)
}

/// Кончается ли текст внутри адреса.
///
/// Адрес, напечатанный до конца строки, ещё не закончен: следующая строка
/// может его продолжить. Проверяем так: последняя найденная ссылка кончается
/// ровно там, где кончается текст.
fn ends_inside_address(text: &str) -> bool {
    let mut last: Option<(usize, bool)> = None;
    for link in finder().links(text) {
        last = Some((link.end(), matches!(link.kind(), LinkKind::Url)));
    }
    match last {
        Some((end, true)) => text[end..].trim().is_empty(),
        _ => false,
    }
}

/// Похоже ли слово на кусок адреса.
///
/// Только наборы ASCII: кириллица в адресе — это уже другой текст, а не
/// продолжение. И в слове должен быть хоть один знак, какой бывает в адресе:
/// цифра или разделитель. Иначе подойдёт любое слово, а приклеенное слово
/// портит адрес намертво.
fn looks_like_address_part(word: &str) -> bool {
    let mut chars = word.chars();
    let Some(first) = chars.next() else { return false; };
    if !(first.is_ascii_alphanumeric() || first == '-' || first == '.') {
        return false;
    }
    // Схема — это уже новый адрес, а не продолжение прежнего.
    let lower = word.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("www.") {
        return false;
    }
    let marked = word
        .chars()
        .any(|c| c.is_ascii_digit() || "-._~/%=&?#+:@".contains(c));
    marked
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-._~:/?#@!$&'()*+,;=%".contains(c))
}

/// Угаданные по тексту ссылки: адреса, набранные словами.
///
/// Адрес, уже накрытый записанной ссылкой, второй раз не нужен: у записанной
/// может быть свой адрес, отличный от напечатанного.
fn guessed_links(lines: &[TextLine], stored: &[(Rect, LinkTarget)]) -> Vec<Guessed> {
    let mut guessed = Vec::new();
    for block in blocks(lines) {
        for link in finder().links(&block.text) {
            let Some(uri) = uri_of(link.as_str(), link.kind()) else {
                continue;
            };
            let start = link.start();
            let end = link.end();
            // Ссылка может лежать на нескольких словах — и на нескольких
            // строках, если адрес разорван переносом.
            let rects: Vec<Rect> = block
                .pieces
                .iter()
                .filter(|piece| piece.start < end && start < piece.end)
                .map(|piece| piece.rect)
                .collect();
            if rects.is_empty() {
                continue;
            }
            if rects
                .iter()
                .any(|rect| stored.iter().any(|(own, _)| overlaps(own, rect)))
            {
                continue;
            }
            guessed.push(Guessed { rects, uri });
        }
    }
    guessed
}
/// Ссылки в собственных координатах страницы — записанные и угаданные.
///
/// Общая для просмотрщика и для [`autolink`]: одно правило «что считать
/// адресом» на оба места, иначе кнопка «сделать ссылками» делала бы ссылками
/// не то, что просмотрщик уже показывал ссылками.
fn collect(
    doc: &PdfDocument,
    page: &PdfPage,
    lines: &[TextLine],
) -> (Vec<(Rect, LinkTarget)>, Vec<Guessed>) {
    let mut stored = Vec::new();
    for link in page.links().iter() {
        let Ok(bounds) = link.rect() else { continue };
        let rect = Rect::new(
            bounds.left().value,
            bounds.bottom().value,
            bounds.right().value,
            bounds.top().value,
        );
        if let Some(target) = target_of(doc, &link) {
            stored.push((rect, target));
        }
    }

    let guessed = guessed_links(lines, &stored);
    (stored, guessed)
}

/// Действие ссылки: адрес или страница. Прочее (запуск, JavaScript, чужой
/// файл) не показываем вовсе — щёлкать по нему незачем.
fn target_of(doc: &PdfDocument, link: &PdfLink) -> Option<LinkTarget> {
    if let Some(action) = link.action() {
        if let Some(uri) = action.as_uri_action() {
            return uri.uri().ok().map(|uri| LinkTarget::Uri { uri });
        }
        if let Some(local) = action.as_local_destination_action() {
            return destination_target(doc, &local.destination().ok()?);
        }
    }
    destination_target(doc, &link.destination()?)
}

/// Место назначения: страница и точка на ней.
fn destination_target(doc: &PdfDocument, destination: &PdfDestination) -> Option<LinkTarget> {
    let index = destination.page_index().ok()?;
    let top = destination_top(doc, index, destination);
    Some(LinkTarget::Page {
        page: index as u32 + 1,
        top,
    })
}

/// Точка назначения на экране: пункты от верхнего края целевой страницы.
///
/// Назначение умеет указывать и на конкретное место — рисунок, таблицу, строку.
/// Без точки страница открывается с начала, и человек ищет нужное место сам.
fn destination_top(doc: &PdfDocument, index: i32, destination: &PdfDestination) -> Option<f32> {
    let point = match destination.view_settings().ok()? {
        // XYZ: точка известна целиком — её и переводим на экран.
        PdfDestinationViewSettings::SpecificCoordinatesAndZoom(x, y, _) => match (x, y) {
            (Some(x), Some(y)) => Point::At(x.value, y.value),
            // Горизонталь не задан, вертикаль — есть: место найти можно,
            // прокрутка по горизонтали нам и не нужна.
            (None, Some(y)) => Point::Top(y.value),
            // Точки нет вовсе — страница открывается с начала.
            _ => return None,
        },
        // FitH: известен только верхний край страницы.
        PdfDestinationViewSettings::FitPageHorizontallyToWindow(y) => Point::Top(y?.value),
        _ => return None,
    };
    let target = doc.pages().get(index).ok()?;
    let display = PageDisplay::of(&target);
    match point {
        Point::At(x, y) => {
            let (_, top) = display.to_display(x, y);
            Some(top)
        }
        Point::Top(y) => {
            // На повёрнутой странице вертикаль — чужая ось, и верхний край
            // сюда не перевести: прокрутка к началу страницы лучше, чем мимо.
            if display.rotation == 90 || display.rotation == 270 {
                return None;
            }
            let (_, top) = display.to_display(0.0, y);
            Some(top)
        }
    }
}

fn overlaps(a: &Rect, b: &Rect) -> bool {
    a.x0 < b.x1 && b.x0 < a.x1 && a.y0 < b.y1 && b.y0 < a.y1
}

/// Ссылки страницы для просмотрщика.
///
/// `to_display` — пересчёт текстового слоя, тот же самый: ссылка обязана лечь
/// ровно на свой текст и на повёрнутой странице.
pub fn page_links(
    doc: &PdfDocument,
    page: &PdfPage,
    lines: &[TextLine],
    to_display: impl Fn(f32, f32) -> (f32, f32),
) -> Vec<PageLinkBox> {
    let (stored, guessed) = collect(doc, page, lines);
    let place = |rect: Rect, target: LinkTarget, stored: bool| {
        let (ax, ay) = to_display(rect.x0, rect.y1);
        let (bx, by) = to_display(rect.x1, rect.y0);
        PageLinkBox {
            left: ax.min(bx),
            top: ay.min(by),
            width: (bx - ax).abs(),
            height: (by - ay).abs(),
            target,
            stored,
        }
    };
    stored
        .into_iter()
        .map(|(rect, target)| place(rect, target, true))
        .chain(guessed.into_iter().flat_map(|link| {
            // Адрес, перенесённый на другую строку, лежит на двух рамках —
            // обе под ссылкой, обе открывают один адрес.
            let target = LinkTarget::Uri { uri: link.uri.clone() };
            link.rects
                .into_iter()
                .map(move |rect| place(rect, target.clone(), false))
        }))
        .filter(|link| link.width > 0.5 && link.height > 0.5)
        .collect()
}

/// Ссылки страницы в координатах страницы — без пересчёта на экран.
///
/// Markdown-экспорту нужны именно страничные рамки: по ним он узнаёт, какие
/// слова попали в ссылку, и оборачивает их в разметку. Пересчёт на экран был
/// бы лишним — рамки нужны в тех же координатах, что и строки текстового
/// слоя.
pub fn page_link_targets(
    doc: &PdfDocument,
    page: &PdfPage,
    lines: &[TextLine],
) -> Vec<(Rect, LinkTarget)> {
    let (stored, guessed) = collect(doc, page, lines);
    stored
        .into_iter()
        .chain(guessed.into_iter().flat_map(|link| {
            // Адрес, перенесённый на другую строку, лежит на двух рамках —
            // обе под ссылкой, обе открывают один адрес.
            let target = LinkTarget::Uri { uri: link.uri.clone() };
            link.rects.into_iter().map(move |rect| (rect, target.clone()))
        }))
        .collect()
}

// ---------------------------------------------------------------------------
// Запись
// ---------------------------------------------------------------------------

/// Адрес для словаря `/URI`: только ASCII (PDF 32000-1, 12.6.4.7).
///
/// Кириллический домен или путь без кодирования иные читалки показывают
/// «кракозябрами», а иные не открывают вовсе. Кодируем всё за пределами ASCII
/// процентами — так адрес прочтёт любой.
fn ascii_uri(uri: &str) -> String {
    let mut out = String::with_capacity(uri.len());
    for ch in uri.trim().chars() {
        if ch.is_ascii() && !ch.is_ascii_control() && ch != ' ' {
            out.push(ch);
        } else {
            let mut buffer = [0u8; 4];
            for byte in ch.encode_utf8(&mut buffer).bytes() {
                out.push_str(&format!("%{byte:02X}"));
            }
        }
    }
    out
}

/// Проверяет цель до записи: адрес — открываемый, страница — существующая.
fn check_target(target: &LinkTarget, pages: u32) -> AppResult<()> {
    match target {
        LinkTarget::Uri { uri } if !is_safe_uri(uri) => Err(AppError::msg(
            "Ссылка должна начинаться с http://, https:// или mailto:",
        )),
        LinkTarget::Page { page, .. } if *page == 0 || *page > pages => Err(AppError::msg(
            format!("Страницы {page} нет: в документе {pages}"),
        )),
        _ => Ok(()),
    }
}

/// Аннотация `/Link` без рамки — как у ссылок, которые ставит Word.
fn link_annotation(
    doc: &mut Document,
    page_id: ObjectId,
    rect: Rect,
    target: &LinkTarget,
    page_ids: &[ObjectId],
) -> ObjectId {
    let mut annotation = dictionary! {
        "Type" => "Annot",
        "Subtype" => "Link",
        "Rect" => vec![rect.x0.into(), rect.y0.into(), rect.x1.into(), rect.y1.into()],
        // Нулевая рамка: иначе иные читалки обводят ссылку чёрной линией.
        "Border" => vec![0.into(), 0.into(), 0.into()],
        // Печатать можно, прятать нельзя — флаг Print.
        "F" => 4,
        "P" => Object::Reference(page_id),
    };
    match target {
        LinkTarget::Uri { uri } => annotation.set(
            "A",
            dictionary! {
                "S" => "URI",
                "URI" => Object::string_literal(ascii_uri(uri)),
            },
        ),
        LinkTarget::Page { page, .. } => annotation.set(
            "Dest",
            vec![
                Object::Reference(page_ids[(*page - 1) as usize]),
                Object::Name(b"Fit".to_vec()),
            ],
        ),
    }
    doc.add_object(annotation)
}

/// Дописывает аннотацию в `/Annots` страницы.
///
/// Массив бывает прямо в словаре страницы и бывает отдельным объектом по
/// ссылке. Во втором случае правка словаря страницы завела бы новый массив
/// рядом со старым, и прежние аннотации пропали бы.
fn push_annotation(doc: &mut Document, page_id: ObjectId, annotation: ObjectId) -> AppResult<()> {
    let existing = doc
        .get_object(page_id)?
        .as_dict()?
        .get(b"Annots")
        .ok()
        .cloned();
    match existing {
        Some(Object::Reference(id)) => {
            doc.get_object_mut(id)?
                .as_array_mut()?
                .push(Object::Reference(annotation));
        }
        Some(Object::Array(mut items)) => {
            items.push(Object::Reference(annotation));
            doc.get_object_mut(page_id)?.as_dict_mut()?.set("Annots", items);
        }
        _ => {
            doc.get_object_mut(page_id)?
                .as_dict_mut()?
                .set("Annots", vec![Object::Reference(annotation)]);
        }
    }
    Ok(())
}

/// Ставит ссылку на страницу: рамка в координатах экрана, цель — адрес или
/// страница этого же документа.
pub fn add_link(
    source: &SourceRef,
    page: u32,
    rect: MarkupRect,
    target: &LinkTarget,
    output: &Path,
) -> AppResult<OpOutcome> {
    let timer = Timer::start();
    let mut doc = pdfdoc::load(&source.as_path(), source.password())?;
    let page_ids = pdfdoc::page_ids(&doc);
    let total = page_ids.len() as u32;
    if page == 0 || page > total {
        return Err(AppError::msg(format!("Страницы {page} нет: в документе {total}")));
    }
    check_target(target, total)?;
    if rect.width < 2.0 || rect.height < 2.0 {
        return Err(AppError::msg("Рамка ссылки слишком мала — протяните её по тексту"));
    }

    let page_id = page_ids[(page - 1) as usize];
    let area = pdfdoc::visible_box(&doc, page_id);
    let rotation = pdfdoc::page_rotation(&doc, page_id);
    let pdf_rect = rect_to_pdf(area, rotation, rect);

    let annotation = link_annotation(&mut doc, page_id, pdf_rect, target, &page_ids);
    push_annotation(&mut doc, page_id, annotation)?;
    pdfdoc::save_cached(doc, output, source.password())?;

    Ok(OpOutcome::single(output, total, timer.ms()).note(match target {
        LinkTarget::Uri { uri } => format!("Ссылка на {uri}"),
        LinkTarget::Page { page, .. } => format!("Ссылка на страницу {page}"),
    }))
}

/// Ссылка на выделенный текст: несколько рамок на одной странице, одна цель.
///
/// Выделенная фраза ложится на несколько строк, и у каждой своя рамка.
/// Ставить их по одной значило бы пересобирать файл столько раз, сколько
/// строк в выделении, — поэтому все рамки пишутся за один проход.
pub fn add_link_rects(
    source: &SourceRef,
    page: u32,
    rects: &[MarkupRect],
    target: &LinkTarget,
    output: &Path,
) -> AppResult<OpOutcome> {
    let timer = Timer::start();
    if rects.is_empty() {
        return Err(AppError::msg("Выделите текст — ссылку ставить не на что"));
    }
    let mut doc = pdfdoc::load(&source.as_path(), source.password())?;
    let page_ids = pdfdoc::page_ids(&doc);
    let total = page_ids.len() as u32;
    if page == 0 || page > total {
        return Err(AppError::msg(format!("Страницы {page} нет: в документе {total}")));
    }
    check_target(target, total)?;

    let page_id = page_ids[(page - 1) as usize];
    let area = pdfdoc::visible_box(&doc, page_id);
    let rotation = pdfdoc::page_rotation(&doc, page_id);
    let mut added = 0u32;
    for rect in rects {
        // Рамка, в которую нечего тыкать, ссылкой не становится.
        if rect.width < 2.0 || rect.height < 2.0 {
            continue;
        }
        let pdf_rect = rect_to_pdf(area, rotation, *rect);
        let annotation = link_annotation(&mut doc, page_id, pdf_rect, target, &page_ids);
        push_annotation(&mut doc, page_id, annotation)?;
        added += 1;
    }
    if added == 0 {
        return Err(AppError::msg("Рамка ссылки слишком мала — выделите текст"));
    }
    pdfdoc::save_cached(doc, output, source.password())?;

    Ok(OpOutcome::single(output, total, timer.ms()).note(match target {
        LinkTarget::Uri { uri } => format!("Ссылка на {uri}"),
        LinkTarget::Page { page, .. } => format!("Ссылка на страницу {page}"),
    }))
}

/// Ссылка, которую ставят по контуру найденного кода.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkItem {
    /// Страница, с единицы.
    pub page: u32,
    /// Рамка в координатах экрана: пункты от левого верхнего угла.
    pub rect: MarkupRect,
    /// Адрес, который открывает ссылка.
    pub uri: String,
}

/// Можно ли по этой ссылке что-то записать.
///
/// Адрес, который открывать нельзя, ссылкой не становится: код может нести
/// что угодно, а ссылка в документе — это действие по щелчку. Рамка, в
/// которую нечего тыкать, — тоже: по ней в итоге не попасть.
fn writable(item: &LinkItem, total: u32) -> bool {
    item.page >= 1
        && item.page <= total
        && is_safe_uri(&item.uri)
        && item.rect.width >= 2.0
        && item.rect.height >= 2.0
}

/// Ставит сразу несколько ссылок: по контуру найденных кодов.
///
/// Документ открывается и сохраняется один раз: [`add_link`] на каждый код
/// пересобирал бы весь файл, а кодов на листе бывает по десятку.
///
/// Адреса, которые открывать нельзя, пропускаются: человек увидит в
/// примечании, что один код не стал ссылкой, и не будет гадать почему.
pub fn add_links(source: &SourceRef, items: &[LinkItem], output: &Path) -> AppResult<OpOutcome> {
    let timer = Timer::start();
    if items.is_empty() {
        return Err(AppError::msg("Ссылаться не на что: коды не найдены"));
    }
    let mut doc = pdfdoc::load(&source.as_path(), source.password())?;
    let page_ids = pdfdoc::page_ids(&doc);
    let total = page_ids.len() as u32;

    let mut added = 0u32;
    let mut skipped = 0u32;
    for item in items {
        if !writable(item, total) {
            skipped += 1;
            continue;
        }
        let target = LinkTarget::Uri {
            uri: item.uri.clone(),
        };
        let page_id = page_ids[(item.page - 1) as usize];
        let area = pdfdoc::visible_box(&doc, page_id);
        let rotation = pdfdoc::page_rotation(&doc, page_id);
        let pdf_rect = rect_to_pdf(area, rotation, item.rect);
        let annotation = link_annotation(&mut doc, page_id, pdf_rect, &target, &page_ids);
        push_annotation(&mut doc, page_id, annotation)?;
        added += 1;
    }

    if added == 0 {
        return Err(AppError::msg(
            "Ни одну ссылку поставить не удалось: коды не несут открываемого адреса",
        ));
    }
    pdfdoc::save_cached(doc, output, source.password())?;

    let mut outcome =
        OpOutcome::single(output, total, timer.ms()).note(format!("Ссылок поставлено: {added}"));
    if skipped > 0 {
        outcome = outcome.note(format!("Пропущено кодов: {skipped}"));
    }
    Ok(outcome)
}

/// Убирает записанные ссылки, задетые рамкой.
pub fn remove_link(source: &SourceRef, page: u32, rect: MarkupRect, output: &Path) -> AppResult<OpOutcome> {
    let timer = Timer::start();
    let mut doc = pdfdoc::load(&source.as_path(), source.password())?;
    let page_ids = pdfdoc::page_ids(&doc);
    let total = page_ids.len() as u32;
    if page == 0 || page > total {
        return Err(AppError::msg(format!("Страницы {page} нет: в документе {total}")));
    }
    let page_id = page_ids[(page - 1) as usize];
    let area = pdfdoc::visible_box(&doc, page_id);
    let rotation = pdfdoc::page_rotation(&doc, page_id);
    let zone = rect_to_pdf(area, rotation, rect);

    let annots = match doc.get_object(page_id)?.as_dict()?.get(b"Annots") {
        Ok(Object::Reference(id)) => (Some(*id), doc.get_object(*id)?.as_array()?.clone()),
        Ok(Object::Array(items)) => (None, items.clone()),
        _ => return Err(AppError::msg("На странице нет записанных ссылок")),
    };

    let before = annots.1.len();
    let kept: Vec<Object> = annots
        .1
        .into_iter()
        .filter(|item| !is_link_in(&doc, item, &zone))
        .collect();
    let removed = before - kept.len();
    if removed == 0 {
        return Err(AppError::msg("Под указателем нет записанной ссылки"));
    }
    match annots.0 {
        Some(id) => *doc.get_object_mut(id)? = Object::Array(kept),
        None => doc.get_object_mut(page_id)?.as_dict_mut()?.set("Annots", kept),
    }
    pdfdoc::save_cached(doc, output, source.password())?;
    Ok(OpOutcome::single(output, total, timer.ms()).note(format!("Убрано ссылок: {removed}")))
}

/// Аннотация `/Link`, рамка которой задевает зону.
fn is_link_in(doc: &Document, item: &Object, zone: &Rect) -> bool {
    let dict = match item {
        Object::Reference(id) => doc.get_object(*id).and_then(Object::as_dict),
        Object::Dictionary(dict) => Ok(dict),
        _ => return false,
    };
    let Ok(dict) = dict else { return false };
    let is_link = dict
        .get(b"Subtype")
        .and_then(Object::as_name)
        .map(|name| name == b"Link")
        .unwrap_or(false);
    if !is_link {
        return false;
    }
    let Ok(rect) = dict.get(b"Rect").and_then(Object::as_array) else {
        return false;
    };
    let numbers: Vec<f32> = rect.iter().filter_map(|value| value.as_float().ok()).collect();
    if numbers.len() != 4 {
        return false;
    }
    let own = Rect::new(
        numbers[0].min(numbers[2]),
        numbers[1].min(numbers[3]),
        numbers[0].max(numbers[2]),
        numbers[1].max(numbers[3]),
    );
    overlaps(&own, zone)
}

/// Итог [`autolink`].
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutolinkReport {
    pub outcome: OpOutcome,
    /// Сколько ссылок поставлено.
    pub added: u32,
}

/// Делает ссылками все адреса, набранные в тексте.
///
/// Рамки берутся у слов в собственных координатах страницы — в тех же, в
/// которых пишется `/Rect`, так что пересчёта нет вовсе. Адрес, уже накрытый
/// ссылкой, не трогаем.
pub fn autolink(source: &SourceRef, output: &Path) -> AppResult<AutolinkReport> {
    let timer = Timer::start();
    let input = source.as_path();

    // Сначала PDFium: слова и уже записанные ссылки. Документ отпускается до
    // записи — замок движка держать незачем, пока работает lopdf.
    let found: Vec<(u32, Vec<(Rect, LinkTarget)>)> = {
        let document = crate::pdfium_engine::open(&input, source.password())?;
        let total = document.pages().len() as u32;
        let spec = source.pages.clone().unwrap_or_default();
        let targets = util::parse_page_ranges(&spec, total)?;
        let mut found = Vec::new();
        for number in targets {
            let page = document.pages().get((number - 1) as i32)?;
            let lines = info::page_text_lines(&page)?;
            let (_, guessed) = collect(&document, &page, &lines);
            if !guessed.is_empty() {
                // Адрес, перенесённый на другую строку, пишется двумя
                // аннотациями: на каждую строку — по одной, адрес у них общий.
                let links: Vec<(Rect, LinkTarget)> = guessed
                    .into_iter()
                    .flat_map(|link| {
                        let target = LinkTarget::Uri { uri: link.uri.clone() };
                        link.rects.into_iter().map(move |rect| (rect, target.clone()))
                    })
                    .collect();
                found.push((number, links));
            }
        }
        found
    };

    let added: u32 = found.iter().map(|(_, links)| links.len() as u32).sum();
    if added == 0 {
        // Адресов без ссылок не нашлось — не отказ, а ответ «ноль»: документ
        // не трогаем и файл не пишем вовсе, выходов нет.
        return Ok(AutolinkReport {
            outcome: OpOutcome {
                outputs: Vec::new(),
                page_count: 0,
                size_bytes: 0,
                total_size_bytes: 0,
                elapsed_ms: timer.ms(),
                notes: vec!["Адресов без ссылок не нашлось".into()],
                restrictions_dropped: false,
            },
            added: 0,
        });
    }

    let mut doc = pdfdoc::load(&input, source.password())?;
    let page_ids = pdfdoc::page_ids(&doc);
    // Номера страниц приходят из интерфейса, а список страниц — из документа,
    // и они могут разойтись: страницу удалили, документ пересобрали. Раньше
    // здесь стоял `page_ids[..]`, и расхождение роняло приложение целиком.
    let mut skipped = 0u32;
    for (number, links) in &found {
        // Номер страницы приходит из интерфейса: он может быть и нулевым.
        let Some(index) = number.checked_sub(1) else {
            skipped += links.len() as u32;
            continue;
        };
        let Some(page_id) = page_ids.get(index as usize).copied() else {
            skipped += links.len() as u32;
            continue;
        };
        for (rect, target) in links {
            let annotation = link_annotation(&mut doc, page_id, *rect, target, &page_ids);
            push_annotation(&mut doc, page_id, annotation)?;
        }
    }
    pdfdoc::save_cached(doc, output, source.password())?;

    let mut outcome = OpOutcome::single(output, page_ids.len() as u32, timer.ms())
        .note(format!("Поставлено ссылок: {added}"));
    if skipped > 0 {
        outcome = outcome.note(format!(
            "Пропущено ссылок на несуществующих страницах: {skipped}"
        ));
    }
    Ok(AutolinkReport { outcome, added })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::info::Word;

    /// Строка из одного слова — для проверки переноса адреса.
    fn test_line(text: &str, top: f32) -> TextLine {
        let width = text.chars().count() as f32 * 5.0;
        let rect = Rect::new(50.0, top - 12.0, 50.0 + width, top);
        TextLine {
            rect,
            words: vec![Word {
                text: text.to_string(),
                rect,
                ink_rect: None,
                font_size: 11.0,
                style: 0,
                first_index: 0,
                last_index: text.chars().count(),
            }],
        }
    }

    /// Адрес, перенесённый на следующую строку, — один адрес.
    #[test]
    fn адрес_с_переносом_собирается_целиком() {
        let lines = vec![
            test_line("https://doi.org/10.22416/1382-4376-2026-", 700.0),
            test_line("36-2-7-24", 680.0),
        ];
        let guessed = guessed_links(&lines, &[]);
        assert_eq!(guessed.len(), 1, "адрес должен быть один");
        assert_eq!(
            guessed[0].uri,
            "https://doi.org/10.22416/1382-4376-2026-36-2-7-24",
            "перенос не должен рвать адрес"
        );
        assert_eq!(guessed[0].rects.len(), 2, "адрес лежит на двух строках");
    }

    /// Адрес без переноса остаётся как был: следующая строка — не его часть.
    #[test]
    fn адрес_без_переноса_не_растёт() {
        let lines = vec![
            test_line("https://doi.org/10.22416/1382-4376-2026", 700.0),
            test_line("следующая строка", 680.0),
        ];
        let guessed = guessed_links(&lines, &[]);
        assert_eq!(guessed.len(), 1);
        assert_eq!(guessed[0].uri, "https://doi.org/10.22416/1382-4376-2026");
        assert_eq!(guessed[0].rects.len(), 1, "адрес на одной строке");
    }

    /// Чужое слово к адресу не приклеивается.
    #[test]
    fn к_адресу_не_приклеивается_чужое_слово() {
        let lines = vec![
            test_line("https://example.com/path-", 700.0),
            test_line("продолжение", 680.0),
        ];
        let guessed = guessed_links(&lines, &[]);
        assert_eq!(guessed.len(), 1);
        assert_eq!(guessed[0].uri, "https://example.com/path-");
        assert_eq!(guessed[0].rects.len(), 1, "кириллица адрес не продолжает");
    }

    /// Строка в другой колонке — не продолжение адреса.
    #[test]
    fn адрес_не_продолжается_в_другой_колонке() {
        let mut lines = vec![
            test_line("https://example.com/path-", 700.0),
            test_line("36-2-7-24", 680.0),
        ];
        // Вторая колонка: строка выше, а не под первой.
        lines[1].rect = Rect::new(320.0, 700.0, 500.0, 712.0);
        let guessed = guessed_links(&lines, &[]);
        assert_eq!(
            guessed[0].rects.len(),
            1,
            "в другой колонке адрес не продолжается"
        );
    }

    /// Адрес с окружающей пунктуацией: границы ссылки ставит крейт.
    #[test]
    fn адрес_обрезается_по_границам_ссылки() {
        let lines = vec![test_line("(https://example.com/путь).", 700.0)];
        let guessed = guessed_links(&lines, &[]);
        assert_eq!(guessed.len(), 1, "скобки и точка — не часть адреса");
        assert_eq!(guessed[0].uri, "https://example.com/путь");
    }

    /// Почта и «www.» — ссылки, а обычный текст — нет.
    #[test]
    fn обычный_текст_ссылками_не_становится() {
        let lines = vec![
            test_line("Например, т.е. и т.д. — см. рис. 1.", 700.0),
            test_line("support@marin.pdf — www.example.ru", 680.0),
        ];
        let guessed = guessed_links(&lines, &[]);
        let mut uris: Vec<String> = guessed.iter().map(|link| link.uri.clone()).collect();
        uris.sort();
        assert_eq!(
            uris,
            vec![
                "https://www.example.ru".to_string(),
                "mailto:support@marin.pdf".to_string(),
            ],
            "лишних ссылок быть не должно"
        );
    }

    /// Вторая колонка — не продолжение адреса.
    #[test]
    fn адрес_не_продолжается_во_второй_колонке() {
        let mut lines = vec![
            test_line("https://example.com/path-", 700.0),
            test_line("36-2-7-24", 680.0),
        ];
        // Слова второй колонки — справа от первой.
        let width = 100.0;
        lines[1].words[0].rect = Rect::new(320.0, 668.0, 320.0 + width, 680.0);
        lines[1].rect = Rect::new(320.0, 668.0, 320.0 + width, 680.0);
        let guessed = guessed_links(&lines, &[]);
        assert_eq!(
            guessed[0].rects.len(),
            1,
            "в другой колонке адрес не продолжается"
        );
        assert_eq!(guessed[0].uri, "https://example.com/path-");
    }

    #[test]
    fn only_web_and_mail_open_on_click() {
        assert!(is_safe_uri("https://example.com"));
        assert!(is_safe_uri("HTTP://example.com"));
        assert!(is_safe_uri("mailto:someone@example.com"));
        assert!(!is_safe_uri("file:///C:/Windows/System32/calc.exe"));
        assert!(!is_safe_uri("javascript:alert(1)"));
        assert!(!is_safe_uri("ms-settings:"));
    }

    #[test]
    fn a_cyrillic_address_is_written_in_ascii() {
        assert_eq!(ascii_uri("https://пример.рф/а"), "https://%D0%BF%D1%80%D0%B8%D0%BC%D0%B5%D1%80.%D1%80%D1%84/%D0%B0");
        assert_eq!(ascii_uri(" https://example.com/a b "), "https://example.com/a%20b");
    }

    /// Ссылка по найденному коду пишется не всякая.
    ///
    /// Код может нести что угодно, а ссылка в документе — это действие по
    /// щелчку: открывать по ней что попало нельзя.
    #[test]
    fn не_всякий_код_становится_ссылкой() {
        let item = LinkItem {
            page: 1,
            rect: MarkupRect {
                left: 10.0,
                top: 20.0,
                width: 30.0,
                height: 40.0,
            },
            uri: "https://example.com".to_string(),
        };
        assert!(writable(&item, 3), "обычный код должен стать ссылкой");

        // Адрес, который открывать нельзя.
        let dangerous = LinkItem {
            uri: "file:///C:/Windows/System32/calc.exe".to_string(),
            ..item.clone()
        };
        assert!(!writable(&dangerous, 3), "чужой адрес ссылкой быть не должен");

        // Страницы в документе нет.
        let absent = LinkItem {
            page: 9,
            ..item.clone()
        };
        assert!(!writable(&absent, 3), "ссылка на несуществующую страницу");

        // Рамка, в которую нечего тыкать.
        let tiny = LinkItem {
            rect: MarkupRect {
                left: 10.0,
                top: 20.0,
                width: 1.0,
                height: 1.0,
            },
            ..item.clone()
        };
        assert!(!writable(&tiny, 3), "слишком маленькая рамка");
    }

    /// Ссылка по выделенному тексту: у каждой строки выделения своя аннотация,
    /// а рамка, в которую нечего тыкать, ссылкой не становится.
    #[test]
    fn ссылка_по_выделению_пишется_на_каждую_строку() {
        let dir = std::env::temp_dir().join(format!(
            "marinpdf-links-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|since| since.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("временная папка");
        let input = dir.join("in.pdf");
        let output = dir.join("out.pdf");

        let mut doc = Document::with_version("1.7");
        let pages_id = doc.new_object_id();
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        });
        doc.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => vec![page_id.into()],
                "Count" => 1,
            }),
        );
        let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", catalog);
        doc.save(&input).expect("сохранить исходник");

        let source = SourceRef {
            path: util::path_str(&input),
            pages: None,
            password: None,
        };
        let rects = [
            MarkupRect { left: 50.0, top: 100.0, width: 200.0, height: 12.0 },
            MarkupRect { left: 50.0, top: 120.0, width: 150.0, height: 12.0 },
            MarkupRect { left: 50.0, top: 140.0, width: 1.0, height: 1.0 },
        ];
        add_link_rects(
            &source,
            1,
            &rects,
            &LinkTarget::Uri { uri: "https://example.com".into() },
            &output,
        )
        .expect("ссылка по выделению");

        let written = pdfdoc::load(&output, None).expect("перечитать результат");
        let page_id = pdfdoc::page_ids(&written)[0];
        let annots = written
            .get_object(page_id)
            .and_then(Object::as_dict)
            .and_then(|dict| dict.get(b"Annots"))
            .and_then(Object::as_array)
            .expect("аннотации страницы");
        assert_eq!(
            annots.len(),
            2,
            "по ссылке на каждую строку выделения, кроме слишком маленькой"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
