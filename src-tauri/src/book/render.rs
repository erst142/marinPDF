//! Вёрстка книги в PDF — целиком на своём коде.
//!
//! Книга приходит списком блоков (см. [`super::model`]). Здесь они
//! раскладываются по листам A4 и пишутся обычными операторами: `BT`/`ET`
//! для текста, `q`/`cm`/`Do`/`Q` для иллюстраций.
//!
//! ## Почему слова стоят по отдельности
//!
//! Растягивать пробелы между словами умеет оператор `Tw`, но у шрифта с
//! вложенным подмножеством (Type0) `Tc`/`Tw` не работают: пробелы не
//! двигаются, и выключка рассыпается. Поэтому каждое слово ставится на своё
//! место оператором `Tm` — так же, как в правке готового документа
//! ([`crate::editor::layout`]). Побочный плюс: выключка получается точной,
//! лишнее место делится между словами при расстановке, а не шрифтом.
//!
//! ## Документ пишется на диск по мере вёрстки
//!
//! Сборка идёт через [`crate::pdfstream::PdfStream`]: страница уходит в файл
//! как только сверстана, и в памяти остаются только номера объектов —
//! килобайты на книгу, а не мегабайты картинок.
//!
//! Шрифты ставятся в документ последними: подмножество глифов собирается по
//! мере набора текста, и до конца книги неизвестно, какие знаки понадобятся.
//! Поэтому номера их объектов **зарезервированы заранее** — страницы
//! ссылаются на них с самого начала, а сами шрифты дописываются в конец файла
//! под теми же номерами.
//!
//! ## Поток содержимого пишется байтами
//!
//! Операторы не собираются в вектор: список из сотен тысяч операторов на
//! книгу — это миллионы аллокаций, и на них уходила заметная часть времени
//! сборки. Вместо этого операторы пишутся прямо в байты страницы, а `Tf`
//! ставится только при смене начертания или кегля — раньше он повторялся
//! перед каждым словом.

use std::path::Path;

use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream};

use crate::error::{AppError, AppResult};
use crate::imaging;
use crate::ops::Timer;
use crate::pdfdoc::{self, Rect};
use crate::pdfstream::{self, PdfStream};
use crate::textfont::TextFont;

use super::model::{Block, Book, Chapter, MediaKind, Run};

/// Поля листа, пункты (2 см).
pub const MARGIN: f32 = 56.7;
/// Кегль основного текста, пункты.
pub const BODY_SIZE: f32 = 11.5;
/// Междустрочный коэффициент основного текста.
pub const LINE_HEIGHT: f32 = 1.45;
/// Отступ цитаты, пункты.
const QUOTE_INDENT: f32 = 24.0;
/// Разрешение, по которому картинка пересчитывается в пункты.
const ASSUMED_DPI: f32 = 96.0;
/// Имена начертаний в ресурсах страницы: по одному на каждое из четырёх.
const FONT_NAMES: [&str; 4] = ["FB0", "FB1", "FB2", "FB3"];
/// Сторона QR-кода на карточке медиа, пункты: 20 мм.
const QR_SIZE: f32 = 56.7;

/// Настройки вёрстки книги.
#[derive(Debug, Clone)]
pub struct BookLayout {
    /// Обобщённая гарнитура: `serif`, `sans`, `mono`.
    pub family: String,
    /// Кегль основного текста, пункты.
    pub size: f32,
    /// Поля листа, пункты.
    pub margin: f32,
}

impl Default for BookLayout {
    fn default() -> Self {
        BookLayout {
            family: "serif".to_string(),
            size: BODY_SIZE,
            margin: MARGIN,
        }
    }
}

/// Отрезок слова: текст одного начертания.
#[derive(Debug, Clone)]
struct Segment {
    text: String,
    style: usize,
}

/// Слово — набор отрезков разного начертания.
type Word = Vec<Segment>;

/// Слово, готовое к расстановке: измерено и, если не влезает, разрезано.
#[derive(Debug, Clone)]
struct Atom {
    segments: Vec<Segment>,
    width: f32,
    /// Начертание последнего отрезка: по нему меряется пробел после слова.
    style: usize,
    /// Перед словом был пробел.
    space_before: bool,
}

/// Наборщик: раскладывает книгу по листам и пишет операторы.
struct Composer<'a> {
    /// Файл, в который пишется документ.
    pdf: PdfStream,
    fonts: Vec<TextFont>,
    /// Номера объектов шрифтов: зарезервированы заранее, под ними шрифты
    /// допишутся в конце.
    font_ids: Vec<ObjectId>,
    /// Номер объекта дерева страниц: тоже заранее.
    pages_id: ObjectId,
    /// Готовые страницы: их номера понадобятся дереву в конце файла.
    kids: Vec<ObjectId>,
    /// Байты текущего листа: операторы пишутся сразу.
    content: Vec<u8>,
    /// Картинки текущего листа: имя в ресурсах и номер объекта.
    xobjects: Vec<(String, ObjectId)>,
    /// Ссылки текущего листа: рамка и адрес.
    links: Vec<(Rect, String)>,
    /// Верх набора на текущем листе (в системе PDF).
    y: f32,
    layout: BookLayout,
    /// Лист только что начат: у первого абзаца на нём нет отступа сверху.
    fresh_page: bool,
    /// Ход работы: сколько листов сверстано и сколько ожидается.
    progress: Option<&'a (dyn Fn(u32, u32) + Sync)>,
    /// Сколько знаков книги уже сверстано — по ним оценивается число листов.
    laid_out: u64,
    /// Всего знаков в книге.
    total_chars: u64,
    /// Оценка числа листов. Она только растёт: полоса прогресса не должна
    /// пятиться назад, когда оценка уточняется.
    estimate: u32,
}

impl<'a> Composer<'a> {
    fn new(
        pdf: PdfStream,
        layout: BookLayout,
        text: &str,
        progress: Option<&'a (dyn Fn(u32, u32) + Sync)>,
    ) -> AppResult<Composer<'a>> {
        let base = layout.family.clone();
        let names = [
            base.clone(),
            format!("{base}-bold"),
            format!("{base}-italic"),
            format!("{base}-bold-italic"),
        ];
        // Шрифт выбирается с оглядкой на текст: китайская книга обобщённой
        // гарнитурой вышла бы пустыми прямоугольниками.
        let mut fonts: Vec<TextFont> = names
            .iter()
            .map(|name| TextFont::load_named_for(name, text))
            .collect();
        // Внедрение решается до набора: строки в документе пишутся либо кодами
        // символов (базовый шрифт), либо номерами глифов (подмножество), и
        // поменять это на ходу нельзя — ранее записанные строки остались бы в
        // чужой кодировке.
        if !text.chars().all(|c| (' '..='~').contains(&c)) {
            for font in &mut fonts {
                font.embed_always();
            }
        }
        let mut pdf = pdf;
        // Шрифты и дерево страниц получают номера заранее: страницы ссылаются
        // на шрифты с самого начала, а дерево собирается в конце.
        let pages_id = pdf.reserve();
        let font_ids: Vec<ObjectId> = (0..fonts.len()).map(|_| pdf.reserve()).collect();
        let y = Rect::A4.height() - layout.margin;
        Ok(Composer {
            pdf,
            fonts,
            font_ids,
            pages_id,
            kids: Vec::new(),
            content: Vec::new(),
            xobjects: Vec::new(),
            links: Vec::new(),
            y,
            layout,
            fresh_page: true,
            progress,
            laid_out: 0,
            total_chars: text.chars().count() as u64,
            estimate: 0,
        })
    }

    fn font(&self, style: usize) -> &TextFont {
        &self.fonts[style.min(self.fonts.len() - 1)]
    }

    fn width(&self, text: &str, style: usize, size: f32) -> f32 {
        self.font(style).width(text, size)
    }

    fn space_width(&self, style: usize, size: f32) -> f32 {
        self.width(" ", style, size)
    }

    fn ascent(&self, size: f32) -> f32 {
        self.font(0).ascent(size)
    }

    /// Сколько места осталось до нижнего поля.
    fn room(&self) -> f32 {
        self.y - self.layout.margin
    }

    /// Пишет оператор в поток содержимого: сначала операнды, потом имя.
    ///
    /// Формат тот же, что у писателя `lopdf`, — иначе просмотрщик не понял бы
    /// содержимое страницы.
    fn op(&mut self, name: &str, operands: &[Object]) {
        for operand in operands {
            let _ = pdfstream::serialize(&mut self.content, operand);
            self.content.push(b' ');
        }
        self.content.extend_from_slice(name.as_bytes());
        self.content.push(b'\n');
    }

    /// Закрывает текущий лист, если на нём есть что рисовать.
    fn flush_page(&mut self) -> AppResult<()> {
        if self.content.is_empty() {
            return Ok(());
        }
        let mut stream = Stream::new(dictionary! {}, std::mem::take(&mut self.content));
        // Поток содержимого — самый крупный объект в книге, и без сжатия он
        // занимал бы вчетверо больше места.
        let _ = stream.compress();
        let content_id = self.pdf.add(&Object::Stream(stream))?;

        let xobjects = std::mem::take(&mut self.xobjects);
        let links = std::mem::take(&mut self.links);

        let mut fonts = Dictionary::new();
        for (index, id) in self.font_ids.iter().enumerate() {
            fonts.set(FONT_NAMES[index].as_bytes(), Object::Reference(*id));
        }
        let mut resources = Dictionary::new();
        resources.set("Font", Object::Dictionary(fonts));
        if !xobjects.is_empty() {
            let mut dict = Dictionary::new();
            for (name, id) in &xobjects {
                dict.set(name.as_bytes(), Object::Reference(*id));
            }
            resources.set("XObject", Object::Dictionary(dict));
        }

        let mut page = dictionary! {
            "Type" => "Page",
            "Parent" => Object::Reference(self.pages_id),
            "MediaBox" => Rect::A4.to_object(),
            "Contents" => Object::Reference(content_id),
            "Resources" => resources,
        };
        if !links.is_empty() {
            let mut annots = Vec::new();
            for (rect, url) in links {
                let action = dictionary! {
                    "Type" => "Action",
                    "S" => "URI",
                    "URI" => pdfdoc::text_string(&url),
                };
                let id = self.pdf.add(&Object::Dictionary(dictionary! {
                    "Type" => "Annot",
                    "Subtype" => "Link",
                    "Rect" => rect.to_object(),
                    // Без рамки: ссылка видна как карточка, а не как рамка.
                    "Border" => vec![Object::Integer(0), Object::Integer(0), Object::Integer(0)],
                    "A" => Object::Dictionary(action),
                }))?;
                annots.push(Object::Reference(id));
            }
            page.set("Annots", Object::Array(annots));
        }
        let page_id = self.pdf.add(&Object::Dictionary(page))?;
        self.kids.push(page_id);
        self.report();
        Ok(())
    }

    /// Сообщает ход работы: столько листов сверстано, столько ожидается.
    ///
    /// Число листов заранее неизвестно — книгу никто не верстал. Оценка
    /// считается по плотности уже свёрстанного: сколько знаков влезло в
    /// лист, столько и влезет в остальные.
    fn report(&mut self) {
        let Some(report) = self.progress else {
            return;
        };
        let pages = self.kids.len() as u32;
        if self.laid_out > 0 && self.total_chars > 0 {
            let scaled = (self.total_chars as f64 * pages as f64 / self.laid_out as f64).ceil();
            self.estimate = self.estimate.max(scaled as u32);
        }
        // Оценка всегда не меньше свёрстанного: иначе полоса переполняется.
        self.estimate = self.estimate.max(pages);
        report(pages, self.estimate);
    }

    /// Начинает новый лист.
    fn new_page(&mut self) -> AppResult<()> {
        self.flush_page()?;
        self.y = Rect::A4.height() - self.layout.margin;
        self.fresh_page = true;
        Ok(())
    }

    /// Кладёт главу: заголовок и содержимое.
    fn compose_chapter(&mut self, chapter: &Chapter) -> AppResult<()> {
        if let Some(title) = &chapter.title {
            let text = title.trim();
            if !text.is_empty() {
                let runs = vec![(text.to_string(), 1usize)];
                self.heading(1, &runs, 17.0)?;
            }
        }
        for block in &chapter.blocks {
            match block {
                Block::Heading { level, runs } => {
                    let styled = heading_runs(runs);
                    self.heading(*level, &styled, heading_size(*level))?;
                }
                Block::Paragraph { runs } => {
                    let styled = plain_runs(runs);
                    self.paragraph(&styled, self.layout.size, 0.0, 0.0, true)?;
                }
                Block::Quote { runs } => {
                    let styled = plain_runs(runs);
                    self.paragraph(&styled, self.layout.size - 0.5, QUOTE_INDENT, 0.0, true)?;
                }
                Block::Image { data } => self.image(data)?,
                Block::Separator => self.separator()?,
                Block::Media {
                    kind,
                    url,
                    name,
                    title,
                } => self.media_card(*kind, url.as_deref(), name.as_deref(), title.as_deref())?,
            }
        }
        Ok(())
    }

    /// Заголовок: свой кегль, отступ сверху и снизу.
    fn heading(&mut self, level: u8, runs: &[(String, usize)], size: f32) -> AppResult<()> {
        let before = match level {
            1 => 16.0,
            2 => 13.0,
            _ => 10.0,
        };
        let after = match level {
            1 => 9.0,
            2 => 7.0,
            _ => 5.0,
        };
        if !self.fresh_page {
            self.y -= before;
        }
        self.paragraph(runs, size, 0.0, 0.0, false)?;
        self.y -= after;
        Ok(())
    }

    /// Абзац: перенос по словам, выключка, разрядка по ширине.
    fn paragraph(
        &mut self,
        runs: &[(String, usize)],
        size: f32,
        indent_left: f32,
        indent_right: f32,
        justify: bool,
    ) -> AppResult<()> {
        let plain: String = runs.iter().map(|(text, _)| text.as_str()).collect();
        if plain.trim().is_empty() {
            return Ok(());
        }
        // Сверстанные знаки считаем: по ним оценивается, сколько листов
        // будет в книге.
        self.laid_out += plain.chars().count() as u64;
        let rtl = crate::textfont::is_rtl(&plain);
        let left = self.layout.margin + indent_left;
        let right = Rect::A4.width() - self.layout.margin - indent_right;
        let usable = (right - left).max(20.0);

        let atoms = self.build_atoms(runs, size, usable);
        if atoms.is_empty() {
            return Ok(());
        }
        let lines = self.group_lines(&atoms, size, usable);
        let leading = size * LINE_HEIGHT;
        let last = lines.len().saturating_sub(1);
        for (index, line) in lines.iter().enumerate() {
            if self.room() < leading {
                self.new_page()?;
            }
            self.draw_line(
                &atoms,
                line,
                size,
                leading,
                indent_left,
                indent_right,
                justify && index != last,
                rtl,
            );
        }
        // Отступ между абзацами — четверть строки.
        self.y -= size * 0.3;
        Ok(())
    }

    /// Разбивает прогоны на слова и измеряет их.
    fn build_atoms(&self, runs: &[(String, usize)], size: f32, usable: f32) -> Vec<Atom> {
        let mut atoms: Vec<Atom> = Vec::new();
        for (index, word) in split_words(runs).into_iter().enumerate() {
            let space_before = index > 0;
            let width = self.word_width(&word, size);
            let style = word.last().map(|segment| segment.style).unwrap_or(0);
            if width <= usable {
                atoms.push(Atom {
                    segments: word,
                    width,
                    style,
                    space_before,
                });
                continue;
            }
            // Слово шире строки — режем по знакам, иначе оно ушло бы за поля.
            for (index, (piece, piece_width)) in
                self.split_word(&word, size, usable).into_iter().enumerate()
            {
                let style = piece.last().map(|segment| segment.style).unwrap_or(style);
                atoms.push(Atom {
                    segments: piece,
                    width: piece_width,
                    style,
                    // Пробел перед словом — только у первой его части.
                    space_before: space_before && index == 0,
                });
            }
        }
        atoms
    }

    fn word_width(&self, word: &Word, size: f32) -> f32 {
        word.iter()
            .map(|segment| self.width(&segment.text, segment.style, size))
            .sum()
    }

    /// Режет слово по знакам, пока оно не влезет в строку.
    fn split_word(&self, word: &Word, size: f32, usable: f32) -> Vec<(Word, f32)> {
        let mut out: Vec<(Word, f32)> = Vec::new();
        let mut current: Word = Vec::new();
        let mut width = 0.0;
        for segment in word {
            let mut buffer = String::new();
            for ch in segment.text.chars() {
                let glyph = self.width(&ch.to_string(), segment.style, size);
                if width + glyph > usable && !(current.is_empty() && buffer.is_empty()) {
                    if !buffer.is_empty() {
                        current.push(Segment {
                            text: std::mem::take(&mut buffer),
                            style: segment.style,
                        });
                    }
                    out.push((std::mem::take(&mut current), width));
                    width = 0.0;
                }
                buffer.push(ch);
                width += glyph;
            }
            if !buffer.is_empty() {
                current.push(Segment {
                    text: buffer,
                    style: segment.style,
                });
            }
        }
        if !current.is_empty() {
            out.push((current, width));
        }
        out
    }

    /// Раскладывает слова по строкам.
    fn group_lines(&self, atoms: &[Atom], size: f32, usable: f32) -> Vec<Vec<usize>> {
        let mut lines: Vec<Vec<usize>> = Vec::new();
        let mut current: Vec<usize> = Vec::new();
        let mut width = 0.0;
        for (index, atom) in atoms.iter().enumerate() {
            let gap = if atom.space_before {
                self.space_width(atom.style, size)
            } else {
                0.0
            };
            if !current.is_empty() && width + gap + atom.width > usable {
                lines.push(std::mem::take(&mut current));
                width = 0.0;
            }
            let gap = if current.is_empty() { 0.0 } else { gap };
            width += gap + atom.width;
            current.push(index);
        }
        if !current.is_empty() {
            lines.push(current);
        }
        lines
    }

    /// Ставит строку: каждое слово — на своё место.
    #[allow(clippy::too_many_arguments)]
    fn draw_line(
        &mut self,
        atoms: &[Atom],
        line: &[usize],
        size: f32,
        leading: f32,
        indent_left: f32,
        indent_right: f32,
        justify: bool,
        rtl: bool,
    ) {
        let left = self.layout.margin + indent_left;
        let right = Rect::A4.width() - self.layout.margin - indent_right;
        let usable = (right - left).max(20.0);

        // Порядок слов на листе: справа налево — наоборот.
        let order: Vec<usize> = if rtl {
            line.iter().rev().copied().collect()
        } else {
            line.to_vec()
        };

        let mut line_width = 0.0;
        for (position, index) in order.iter().enumerate() {
            let atom = &atoms[*index];
            if position > 0 {
                line_width += self.gap_between(atoms, &order, position, size, rtl);
            }
            line_width += atom.width;
        }

        // Выключка: лишнее место делится между словами, но не больше пробела
        // с лишним — иначе строка рассыпается.
        let gaps = order.len().saturating_sub(1);
        let mut extra = 0.0;
        if justify && gaps > 0 {
            let slack = usable - line_width;
            if slack > 0.0 {
                extra = (slack / gaps as f32).min(self.space_width(0, size) * 2.0);
            }
        }

        let baseline = self.y - self.ascent(size);
        self.content.extend_from_slice(b"BT\n");
        // Начертание меняется посреди строки — вот тогда `Tf` и нужен. Раньше
        // он ставился перед каждым словом, и в файле было вдвое больше
        // операторов, чем нужно.
        let mut active: Option<(usize, f32)> = None;
        let mut x = left;
        for (position, index) in order.iter().enumerate() {
            let atom = &atoms[*index];
            if position > 0 {
                x += self.gap_between(atoms, &order, position, size, rtl) + extra;
            }
            for segment in &atom.segments {
                if active != Some((segment.style, size)) {
                    self.op(
                        "Tf",
                        &[
                            Object::Name(FONT_NAMES[segment.style.min(3)].as_bytes().to_vec()),
                            Object::Real(size),
                        ],
                    );
                    active = Some((segment.style, size));
                }
                self.op(
                    "Tm",
                    &[
                        Object::Real(1.0),
                        Object::Real(0.0),
                        Object::Real(0.0),
                        Object::Real(1.0),
                        Object::Real(x),
                        Object::Real(baseline),
                    ],
                );
                let shown = self.font(segment.style).show(&segment.text, size);
                for operation in shown {
                    self.op(&operation.operator, &operation.operands);
                }
                x += self.width(&segment.text, segment.style, size);
            }
        }
        self.content.extend_from_slice(b"ET\n");
        self.y -= leading;
        self.fresh_page = false;
    }

    /// Пробел между соседними словами строки.
    fn gap_between(
        &self,
        atoms: &[Atom],
        order: &[usize],
        position: usize,
        size: f32,
        rtl: bool,
    ) -> f32 {
        let current = &atoms[order[position]];
        let previous = &atoms[order[position - 1]];
        // Справа налево слова идут в обратном порядке, и пробел стоит перед
        // тем словом, которое логически идёт вторым.
        let spaced = if rtl {
            previous.space_before
        } else {
            current.space_before
        };
        if spaced {
            self.space_width(current.style, size)
        } else {
            0.0
        }
    }

    /// Иллюстрация: вписана в полосу набора, по центру.
    fn image(&mut self, data: &[u8]) -> AppResult<()> {
        let Some((id, width, height)) = embed_image(&mut self.pdf, data) else {
            // Битая картинка не должна ронять книгу: пропускаем её.
            return Ok(());
        };
        if width == 0 || height == 0 {
            return Ok(());
        }
        let scale = 72.0 / ASSUMED_DPI;
        let natural_w = width as f32 * scale;
        let natural_h = height as f32 * scale;
        let usable_w = Rect::A4.width() - self.layout.margin * 2.0;
        let usable_h = Rect::A4.height() - self.layout.margin * 2.0;
        // Маленькую картинку не растягиваем: увеличенная вчетверо иконка
        // смотрится хуже, чем есть.
        let (draw_w, draw_h) = if natural_w <= usable_w && natural_h <= usable_h {
            (natural_w, natural_h)
        } else {
            let fit = (usable_w / natural_w).min(usable_h / natural_h);
            (natural_w * fit, natural_h * fit)
        };

        if self.room() < draw_h + 12.0 {
            self.new_page()?;
        }
        let name = format!("MBI{}", self.xobjects.len());
        self.xobjects.push((name.clone(), id));
        let x = self.layout.margin + (usable_w - draw_w) / 2.0;
        let y = self.y - draw_h;
        self.op("q", &[]);
        self.op(
            "cm",
            &[
                Object::Real(draw_w),
                Object::Real(0.0),
                Object::Real(0.0),
                Object::Real(draw_h),
                Object::Real(x),
                Object::Real(y),
            ],
        );
        self.op("Do", &[Object::Name(name.into_bytes())]);
        self.op("Q", &[]);
        self.y -= draw_h + 12.0;
        self.fresh_page = false;
        Ok(())
    }

    /// Разделитель: короткая линия по центру полосы.
    fn separator(&mut self) -> AppResult<()> {
        self.y -= 8.0;
        if self.room() < 12.0 {
            self.new_page()?;
        }
        let usable = Rect::A4.width() - self.layout.margin * 2.0;
        let width = usable * 0.35;
        let x = Rect::A4.width() / 2.0 - width / 2.0;
        self.op("q", &[]);
        self.op("w", &[Object::Real(0.6)]);
        self.op(
            "RG",
            &[
                Object::Real(0.55),
                Object::Real(0.55),
                Object::Real(0.55),
            ],
        );
        self.op("m", &[Object::Real(x), Object::Real(self.y)]);
        self.op("l", &[Object::Real(x + width), Object::Real(self.y)]);
        self.op("S", &[]);
        self.op("Q", &[]);
        self.y -= 14.0;
        self.fresh_page = false;
        Ok(())
    }

    /// Карточка медиа: QR-код на внешний адрес или подсказка с именем файла.
    ///
    /// Звук, видео и встроенную страницу PDF не показывает. Пропустить их
    /// молча — значит потерять то, что автор книги считал важным. Поэтому на
    /// их месте встаёт карточка: код, который читается с телефона, и подпись
    /// под ним. На самом коде живёт PDF-аннотация: по ней можно перейти и
    /// мышью, без телефона.
    fn media_card(
        &mut self,
        kind: MediaKind,
        url: Option<&str>,
        name: Option<&str>,
        title: Option<&str>,
    ) -> AppResult<()> {
        // Наружу — только такой адрес: в QR-код нельзя класть путь файловой
        // системы, а «открыть папку» человек и так умеет.
        let link = url.filter(|value| {
            let lower = value.trim().to_ascii_lowercase();
            lower.starts_with("http://") || lower.starts_with("https://")
        });
        let matrix = link.and_then(super::qr::matrix);

        // Подпись: вид медиа, название и — для внешнего адреса — сам адрес.
        // По коду пойдёт телефон, а по подписи человек поймёт, куда он
        // собирается.
        let mut caption: Vec<Vec<(String, usize)>> = Vec::new();
        let mut head: Vec<(String, usize)> = vec![(kind.label().to_string(), 1)];
        if let Some(title) = title.filter(|value| !value.is_empty()) {
            head.push((format!(" — {title}"), 0));
        }
        caption.push(head);
        match link {
            Some(url) => caption.push(vec![(url.to_string(), 0)]),
            None => {
                if let Some(name) = name.filter(|value| !value.is_empty()) {
                    caption.push(vec![(format!("Файл в книге: {name}"), 0)]);
                }
                caption.push(vec![(
                    "В PDF медиа не воспроизводится: откройте книгу в читалке.".to_string(),
                    2,
                )]);
            }
        }

        // Запас карточки: поля и просвет между кодом и подписью.
        const CARD_PADDING: f32 = 10.0;
        const CARD_GAP: f32 = 12.0;
        const CAPTION_SIZE: f32 = 9.5;
        let qr_size = if matrix.is_some() { QR_SIZE } else { 0.0 };
        let indent = if qr_size > 0.0 { qr_size + CARD_GAP } else { 0.0 };
        let usable = Rect::A4.width() - self.layout.margin * 2.0 - indent - CARD_PADDING * 2.0;

        // Сколько строк занимает подпись: считаем заранее, чтобы карточка
        // целиком поместилась на лист, а не разъехалась по двум.
        let mut lines = 0usize;
        for runs in &caption {
            let atoms = self.build_atoms(runs, CAPTION_SIZE, usable);
            lines += self.group_lines(&atoms, CAPTION_SIZE, usable).len();
        }
        // Отступ между абзацами подписи — четверть строки, как и в тексте.
        let caption_height =
            lines as f32 * CAPTION_SIZE * LINE_HEIGHT + caption.len() as f32 * CAPTION_SIZE * 0.3;
        let card_height = qr_size.max(caption_height) + CARD_PADDING * 2.0;

        if self.room() < card_height + 12.0 {
            self.new_page()?;
        }

        let card_top = self.y;
        let card_left = self.layout.margin;
        let card_right = Rect::A4.width() - self.layout.margin;
        let card_bottom = card_top - card_height;

        // Рамка карточки — тонкая линия по краю.
        self.op("q", &[]);
        self.op("w", &[Object::Real(0.6)]);
        self.op(
            "RG",
            &[
                Object::Real(0.72),
                Object::Real(0.72),
                Object::Real(0.72),
            ],
        );
        self.op("m", &[Object::Real(card_left), Object::Real(card_top)]);
        self.op("l", &[Object::Real(card_right), Object::Real(card_top)]);
        self.op("l", &[Object::Real(card_right), Object::Real(card_bottom)]);
        self.op("l", &[Object::Real(card_left), Object::Real(card_bottom)]);
        self.op("h", &[]);
        self.op("S", &[]);
        self.op("Q", &[]);

        // QR-код — модулями, прямоугольниками: без картинки и без растра.
        if let Some(matrix) = matrix.as_ref() {
            let x0 = card_left + CARD_PADDING;
            let y0 = card_top - CARD_PADDING - qr_size;
            let module = qr_size / matrix.width as f32;
            self.op("q", &[]);
            self.op(
                "g",
                &[
                    Object::Real(0.0),
                    Object::Real(0.0),
                    Object::Real(0.0),
                ],
            );
            for row in 0..matrix.width {
                for column in 0..matrix.width {
                    if !matrix.at(column, row) {
                        continue;
                    }
                    self.op(
                        "re",
                        &[
                            Object::Real(x0 + column as f32 * module),
                            Object::Real(y0 + (matrix.width - 1 - row) as f32 * module),
                            Object::Real(module),
                            Object::Real(module),
                        ],
                    );
                }
            }
            self.op("f", &[]);
            self.op("Q", &[]);
            // Ссылка живёт на самом коде: щёлкнул мышью — открылось.
            let rect = Rect::new(
                x0,
                Rect::A4.height() - card_top + CARD_PADDING,
                x0 + qr_size,
                Rect::A4.height() - y0,
            );
            if let Some(link) = link {
                self.links.push((rect, link.to_string()));
            }
        }

        // Подпись — справа от кода, а если кода нет, то на всю ширину.
        self.y = card_top - CARD_PADDING;
        for runs in &caption {
            self.paragraph(runs, CAPTION_SIZE, CARD_PADDING + indent, CARD_PADDING, false)?;
        }
        self.y = card_bottom - 12.0;
        self.fresh_page = false;
        Ok(())
    }

    /// Закрывает документ: ставит шрифты, дерево страниц и каталог.
    fn finish(mut self, book: &Book) -> AppResult<u32> {
        self.flush_page()?;

        // Книга без единого листа — не документ, а пустота: открывать её нечем.
        // Такое бывает, когда в книге есть только иллюстрации, и ни одна не
        // вставилась (битый файл, неподдерживаемый формат), — тогда вёрстка
        // не нарисовала ничего, а `flush_page` не завёл ни одного листа. Раньше
        // такая книга возвращалась как успех с нулём листов, и приложение
        // открывало пустой документ.
        if self.kids.is_empty() {
            return Err(AppError::msg(
                "В книге не нашлось ни одного листа: текст пуст, а иллюстрации не читаются",
            ));
        }

        // Шрифты — последними: подмножество глифов собрано за всю книгу.
        // Номера у них уже зарезервированы, страницы на них ссылаются.
        for (index, font) in self.fonts.iter().enumerate() {
            let mut scratch = Document::with_version("1.7");
            let root = font.install(&mut scratch)?;
            let id = self.font_ids[index];
            self.pdf.absorb(&scratch, root, id)?;
        }

        let count = self.kids.len() as i64;
        let kids: Vec<Object> = self.kids.iter().map(|id| Object::Reference(*id)).collect();
        self.pdf.write(
            self.pages_id,
            &Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Count" => Object::Integer(count),
                "Kids" => Object::Array(kids),
            }),
        )?;

        let mut info = Dictionary::new();
        if let Some(title) = book.title.as_deref() {
            info.set("Title", pdfdoc::text_string(title));
        }
        if let Some(author) = book.author.as_deref() {
            info.set("Author", pdfdoc::text_string(author));
        }
        info.set("Producer", pdfdoc::text_string("marinPDF"));
        let info_id = self.pdf.add(&Object::Dictionary(info))?;

        let catalog_id = self.pdf.add(&Object::Dictionary(dictionary! {
            "Type" => "Catalog",
            "Pages" => Object::Reference(self.pages_id),
        }))?;
        self.pdf.finish(catalog_id, Some(info_id))?;
        Ok(count as u32)
    }
}

/// Встраивает картинку в поток: свой документ на картинку, потом перенос.
///
/// Картинка уходит в файл сразу и больше не лежит в памяти: у книги с сотней
/// иллюстраций это десятки мегабайт, которые держались до конца сборки.
fn embed_image(pdf: &mut PdfStream, data: &[u8]) -> Option<(ObjectId, u32, u32)> {
    let mut scratch = Document::with_version("1.7");
    let embedded = imaging::embed_bytes(&mut scratch, data).ok()?;
    // Номер объекта резервируется заранее: картинка попадает в ресурсы
    // страницы, а та пишется сразу после неё.
    let id = pdf.reserve();
    pdf.absorb(&scratch, embedded.id, id).ok()?;
    Some((id, embedded.width, embedded.height))
}

/// Кегль заголовка по уровню.
fn heading_size(level: u8) -> f32 {
    match level {
        1 => 17.0,
        2 => 14.0,
        3 => 12.5,
        _ => 11.5,
    }
}

/// Прогоны заголовка: заголовок всегда жирный, курсив сохраняется.
fn heading_runs(runs: &[Run]) -> Vec<(String, usize)> {
    runs.iter()
        .map(|run| {
            let style = if run.italic { 3 } else { 1 };
            (run.text.clone(), style)
        })
        .collect()
}

/// Прогоны обычного текста: начертание как в книге.
fn plain_runs(runs: &[Run]) -> Vec<(String, usize)> {
    runs.iter()
        .map(|run| {
            let style = usize::from(run.bold) | (usize::from(run.italic) << 1);
            (run.text.clone(), style)
        })
        .collect()
}

/// Делит прогоны на слова: пробел между словами может стоять на границе
/// прогонов, а само слово — состоять из двух начертаний.
fn split_words(runs: &[(String, usize)]) -> Vec<Word> {
    let mut words: Vec<Word> = Vec::new();
    let mut current: Word = Vec::new();
    let mut pending_space = false;
    for (text, style) in runs {
        for ch in text.chars() {
            if ch.is_whitespace() {
                pending_space = true;
                continue;
            }
            if pending_space {
                if !current.is_empty() {
                    words.push(std::mem::take(&mut current));
                }
                pending_space = false;
            }
            match current.last_mut() {
                Some(segment) if segment.style == *style => segment.text.push(ch),
                _ => current.push(Segment {
                    text: ch.to_string(),
                    style: *style,
                }),
            }
        }
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

/// Собирает книгу в PDF.
///
/// Возвращает число листов. Пишет файл по пути `output`. `progress` получает
/// число сверстанных листов и оценку их общего количества.
///
/// Ход работы идёт по листам, а не по главам: на книге в четыре тысячи
/// страниц глав может быть тридцать, и по ним индикатор стоял бы полминуты,
/// а потом прыгал сразу на девяносто процентов.
pub fn book_to_pdf(
    book: &Book,
    output: &Path,
    layout: &BookLayout,
    progress: Option<&(dyn Fn(u32, u32) + Sync)>,
) -> AppResult<u32> {
    let timer = Timer::start();
    if book.is_empty() {
        return Err(AppError::msg(
            "В книге нет ни одного абзаца: разобрать нечего",
        ));
    }

    let text = book.plain_text();
    let pdf = PdfStream::create(output)?;
    let mut composer = Composer::new(pdf, layout.clone(), &text, progress)?;
    for (index, chapter) in book.chapters.iter().enumerate() {
        // Каждая глава — с нового листа: так книга читается.
        if index > 0 {
            composer.new_page()?;
        }
        composer.compose_chapter(chapter)?;
    }

    let count = composer.finish(book)?;
    let _ = timer.ms();
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Карточка ссылки: на листе должен быть QR-код с адресом.
    ///
    /// Проверяем весь путь: блок книги → PDF → картинка листа → распознанный
    /// код. Код должен читаться тем же движком, которым его прочтёт телефон, —
    /// иначе карточка бесполезна.
    #[test]
    fn карточка_ссылки_даёт_qr_код_с_адресом() {
        if !crate::pdfium_engine::is_available() {
            eprintln!("PDFium недоступен — проверка пропущена");
            return;
        }
        let url = "https://example.org/photo-1.jpg";
        let mut book = Book::default();
        book.chapters.push(Chapter {
            title: Some("Глава".to_string()),
            blocks: vec![Block::Media {
                kind: MediaKind::Link,
                url: Some(url.to_string()),
                name: None,
                title: None,
            }],
        });
        let out = std::env::temp_dir().join("marinpdf-book-link-card.pdf");
        let pages = book_to_pdf(&book, &out, &BookLayout::default(), None).expect("собрать PDF");
        assert!(pages > 0, "книга должна собраться в листы");

        let doc = crate::pdfium_engine::open(&out, None).expect("открыть PDF");
        let total = doc.pages().len();
        let mut found: Vec<String> = Vec::new();
        for index in 0..total {
            let sheet = doc.pages().get(index as i32).expect("страница");
            let image = crate::ops::info::render_page_image(&sheet, 200)
                .expect("нарисовать лист");
            for hit in crate::ops::qr::detect(&image) {
                found.push(hit.value);
            }
        }
        let _ = std::fs::remove_file(&out);
        assert_eq!(
            found,
            vec![url.to_string()],
            "на листе должен быть ровно один код с адресом ссылки"
        );
    }
}
