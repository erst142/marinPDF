//! Чтение DjVu средствами `djvu-rs`: постранично, без внешних программ.
//!
//! Раньше DjVu открывался через `ddjvu` из DjVuLibre, и человеку приходилось
//! ставить его отдельно. `djvu-rs` — чистый Rust: JB2 (штриховые маски), IW44
//! (вейвлетный фон), BZZ и текстовый слой, всё внутри процесса.
//!
//! ## Память
//!
//! Книга в пятьсот страниц не должна занимать в памяти пятьсот страниц.
//! Здесь это держится на трёх вещах, и каждая закрывает свою дыру.
//!
//! * **Файл не читается целиком.** Штатный `djvu_rs::Document::open` делает
//!   `std::fs::read` — вся книга ложится в кучу. Мы открываем через
//!   `MmapDocument`: файл отображается в адресное пространство, и система
//!   подкачивает только те его куски, к которым обращаются, а отпускает их
//!   сама. При открытии разбирается лишь оглавление и заголовки `INFO`.
//!
//! * **Кэши страницы живут не в документе.** Каждая страница `djvu-rs`
//!   копирует свои чанки при первом обращении и кэширует декодированные слои
//!   (фон, маску, текстовый слой) в `OnceLock` — **до закрытия документа**.
//!   Пройти книгу по порядку значило бы собрать в памяти её всю, уже
//!   раскодированной: сами авторы намерили около 11 МБ на страницу. Сбросить
//!   `OnceLock` с копиями чанков через `&self` нельзя вовсе, а
//!   `evict_render_cache` чистит только слои. Зато клон страницы получает
//!   **пустые** кэши (так устроен `Clone` у `DjVuPage`), поэтому
//!   [`DjvuReader::page`] отдаёт клон, а страница в документе остаётся
//!   нетронутой. Всё, что понадобилось для листа, принадлежит [`DjvuSheet`] и
//!   уходит вместе с ним — не по договорённости, а по правилам владения.
//!
//! * **Растр не копируется лишний раз.** Движок рисует в RGBA; RGB для
//!   `image` получается сдвигом байтов **в том же буфере**, а не вторым
//!   буфером рядом с первым (см. [`rgba_into_image`]).
//!
//! Что остаётся на весь документ: смещения страниц и общие словари JB2
//! (`Djbz`), на которые ссылаются страницы через `INCL`. Словарь один на
//! десятки страниц, и декодировать его заново для каждой было бы расточительно
//! — это и делает библиотека, храня его в общем `Arc`.
//!
//! Исключение — «непрямой» DjVu, где каждая страница лежит отдельным файлом
//! рядом с оглавлением. Его библиотека собирает только целиком; такие книги
//! редки, и ради них не стоит писать свой разбор.
//!
//! ## Координаты
//!
//! Всё, что отдаёт лист, — в **исходной** ориентации страницы и в её
//! пикселях, начало отсчёта в левом верхнем углу: слова текстового слоя,
//! маска, растр. Поворот из `INFO` сообщается отдельно ([`DjvuSheet::rotation`]),
//! а применяет его тот, кто показывает. При сборке PDF это `/Rotate`: так
//! невидимый текст ложится на картинку без пересчёта рамок, и слово остаётся
//! горизонтальным в пространстве страницы, а не стоит на боку.

use std::path::{Path, PathBuf};

use djvu_rs::djvu_document::MmapDocument;
use djvu_rs::djvu_render::{self, RecoveredLayer, RenderOptions, UserRotation};
use djvu_rs::text::{TextZone, TextZoneKind};
use djvu_rs::{Bitmap, DjVuBookmark, DjVuPage, DocError, Jb2Error, Rotation};
use image::{DynamicImage, GrayImage, RgbImage};

use crate::error::{AppError, AppResult};
use crate::winocr::RawWord;

/// Предел растра страницы в пикселях — и того, что просят у движка, и того,
/// что уходит наружу.
///
/// Лист A0 при 300 dpi — 139 миллионов пикселей, в RGBA больше полугигабайта.
/// Такое разрешение никому не нужно на экране, а памяти стоит. `djvu-rs` сам
/// отказывает только на 512 миллионах, а его `Pixmap` на 64 миллионах молча
/// отдаёт пустую картинку вместо ошибки. Поэтому ограничиваем раньше обоих:
/// 40 миллионов — это A3 при 400 dpi, 160 МБ на время отрисовки одного листа.
const MAX_RENDER_PIXELS: u64 = 40_000_000;

/// Разрешение, которое принимается, если в заголовке страницы записано
/// что-то несуразное. DjVuLibre поступает так же.
const FALLBACK_DPI: u32 = 300;

/// Шаг компоновщика `djvu-rs` измеряется в шестнадцатых долях пикселя
/// (`FRACBITS = 4` в `djvu_render.rs`) — отсюда условие точности в
/// [`Drawing::plan`].
const ENGINE_FRAC: u64 = 16;

fn doc_error(path: &Path, error: impl std::fmt::Display) -> AppError {
    AppError::msg(format!(
        "{}: файл DjVu не читается — {error}",
        path.file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| path.display().to_string())
    ))
}

// ---------------------------------------------------------------------------
// Документ
// ---------------------------------------------------------------------------

/// Открытый DjVu. Держит отображение файла и оглавление, но не страницы.
pub struct DjvuReader {
    doc: MmapDocument,
    path: PathBuf,
}

impl DjvuReader {
    /// Открывает файл. Разбирается только структура: страницы — по запросу.
    ///
    /// Пока читатель жив, файл нельзя менять: отображение в память этого не
    /// переживает (так устроен `mmap` в любой системе). Windows это и не
    /// позволит — отображённый файл заблокирован от записи.
    pub fn open(path: &Path) -> AppResult<DjvuReader> {
        let doc = match MmapDocument::open(path) {
            Ok(doc) => doc,
            // «Непрямой» документ: страницы лежат отдельными файлами рядом.
            Err(first) => MmapDocument::open_indirect(path).map_err(|_| doc_error(path, first))?,
        };
        if doc.page_count() == 0 {
            return Err(doc_error(path, "в документе нет страниц"));
        }
        Ok(DjvuReader {
            doc,
            path: path.to_path_buf(),
        })
    }

    pub fn page_count(&self) -> usize {
        self.doc.page_count()
    }

    /// Лист с собственными кэшами. Всё, что понадобится для его разбора,
    /// освобождается вместе с ним.
    pub fn page(&self, index: usize) -> AppResult<DjvuSheet> {
        let page = self
            .doc
            .page(index)
            .map_err(|error| doc_error(&self.path, error))?
            // Клон — не копия данных: чанки страницы он возьмёт из отображения
            // файла при первом обращении, а кэши у него пустые. См. заголовок
            // модуля: именно это держит память на уровне одного листа.
            .clone();
        Ok(DjvuSheet { page })
    }

    /// Листы по порядку, по одному. Предыдущий освобождается, как только
    /// получатель его отпустил.
    pub fn sheets(&self) -> impl Iterator<Item = AppResult<DjvuSheet>> + '_ {
        (0..self.page_count()).map(move |index| self.page(index))
    }

    /// Оглавление с номерами страниц (от нуля).
    pub fn outline(&self) -> Vec<OutlineEntry> {
        let pages = self.page_ids();
        self.doc
            .bookmarks()
            .iter()
            .map(|bookmark| outline_entry(bookmark, &pages, self.page_count()))
            .collect()
    }

    /// Сведения о документе из чанка `METa`/`METz`.
    pub fn metadata(&self) -> DocumentMeta {
        let Ok(Some(meta)) = self.doc.metadata() else {
            return DocumentMeta::default();
        };
        let clean = |value: Option<String>| value.map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        DocumentMeta {
            title: clean(meta.title),
            author: clean(meta.author),
            subject: clean(meta.subject),
            keywords: clean(meta.keywords),
        }
    }

    /// Имена компонентов-страниц по порядку: закладки DjVuLibre нередко
    /// ссылаются на страницу не номером, а именем файла — `#p0012.djvu`.
    fn page_ids(&self) -> Vec<String> {
        self.doc
            .component_directory()
            .unwrap_or_default()
            .into_iter()
            .filter(|entry| entry.kind == 'P')
            .map(|entry| entry.id)
            .collect()
    }
}

/// Сведения о документе.
#[derive(Debug, Clone, Default)]
pub struct DocumentMeta {
    pub title: Option<String>,
    pub author: Option<String>,
    pub subject: Option<String>,
    pub keywords: Option<String>,
}

/// Пункт оглавления.
#[derive(Debug, Clone)]
pub struct OutlineEntry {
    pub title: String,
    /// Страница, от нуля. `None` — ссылка наружу или не разобрана.
    pub page: Option<usize>,
    pub children: Vec<OutlineEntry>,
}

fn outline_entry(bookmark: &DjVuBookmark, pages: &[String], count: usize) -> OutlineEntry {
    OutlineEntry {
        title: clean_text(&bookmark.title),
        page: bookmark_target(&bookmark.url, pages).filter(|&page| page < count),
        children: bookmark
            .children
            .iter()
            .map(|child| outline_entry(child, pages, count))
            .collect(),
    }
}

/// Страница, на которую ведёт адрес закладки.
///
/// Формы, встречающиеся в жизни: `#12` (номер от единицы), `#page=12`,
/// `#page_12`, `#+1` / `#-1` (у DjVuLibre относительные, но от чего — от
/// первой страницы, так их понимает и `djvu-rs`) и `#p0012.djvu` — имя
/// компонента из оглавления `DIRM`. Всё без `#` — внешняя ссылка.
fn bookmark_target(url: &str, pages: &[String]) -> Option<usize> {
    let fragment = url.trim().strip_prefix('#')?;
    if let Some(index) = pages.iter().position(|id| id == fragment) {
        return Some(index);
    }
    let number = fragment
        .strip_prefix("page")
        .map(|rest| rest.trim_start_matches(['=', '_']))
        .unwrap_or(fragment)
        .trim();
    number
        .parse::<i64>()
        .ok()
        .map(|n| (n.max(1) - 1) as usize)
}

// ---------------------------------------------------------------------------
// Лист
// ---------------------------------------------------------------------------

/// Страница DjVu, взятая на разбор. Владеет всем, что для неё декодировано.
pub struct DjvuSheet {
    page: DjVuPage,
}

/// Чем лист нарисован — от этого зависит, как его хранить в PDF.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SheetKind {
    /// Только штриховая маска чёрным по белому — обычная страница книги.
    /// Её можно отдать одним битом на пиксель без единой потери.
    Bilevel,
    /// Есть фон, цветной передний план или цветная краска: нужен растр.
    Picture,
    /// Ни маски, ни фона — белый лист.
    Blank,
}

impl DjvuSheet {
    pub fn index(&self) -> usize {
        self.page.index()
    }

    /// Ширина в пикселях, в исходной ориентации.
    pub fn width(&self) -> u32 {
        self.page.width() as u32
    }

    /// Высота в пикселях, в исходной ориентации.
    pub fn height(&self) -> u32 {
        self.page.height() as u32
    }

    /// Разрешение страницы. Несуразное значение из заголовка (ноль, единица,
    /// десятки тысяч) заменяется на 300 dpi — иначе лист в PDF вышел бы
    /// размером с футбольное поле или с почтовую марку.
    pub fn dpi(&self) -> u32 {
        let dpi = self.page.dpi() as u32;
        if (25..=6000).contains(&dpi) {
            dpi
        } else {
            FALLBACK_DPI
        }
    }

    /// Размер листа в пунктах, в исходной ориентации.
    pub fn size_points(&self) -> (f32, f32) {
        let scale = 72.0 / self.dpi() as f32;
        (self.width() as f32 * scale, self.height() as f32 * scale)
    }

    /// Поворот при показе, по часовой стрелке: 0, 90, 180 или 270 — ровно
    /// в смысле `/Rotate` у страницы PDF.
    pub fn rotation(&self) -> u16 {
        match self.page.rotation() {
            Rotation::None => 0,
            Rotation::Cw90 => 90,
            Rotation::Rot180 => 180,
            Rotation::Ccw90 => 270,
        }
    }

    /// Какие слои у страницы.
    ///
    /// Штриховой считается страница с маской и без всего остального. Палитра
    /// `FGbz` допускается, если все её цвета почти чёрные: кодировщики пишут
    /// её и там, где текст просто чёрный.
    pub fn kind(&self) -> SheetKind {
        let ids = self.page.chunk_ids();
        let has = |id: &[u8; 4]| ids.iter().any(|chunk| chunk == id);
        let mask = has(b"Sjbz") || has(b"Smmr");
        let background = has(b"BG44") || has(b"BGjp") || has(b"BM44") || has(b"PM44");
        let foreground = has(b"FG44") || has(b"FGjp");
        let coloured_ink = self
            .page
            .raw_chunk(b"FGbz")
            .map(|data| match djvu_rs::fgbz_encode::decode_fgbz(data) {
                Ok((palette, _)) => palette.iter().any(|c| c.r.max(c.g).max(c.b) > 64),
                // Палитра не разобралась — пусть решает честная отрисовка.
                Err(_) => true,
            })
            .unwrap_or(false);

        match (mask, background || foreground || coloured_ink) {
            (true, false) => SheetKind::Bilevel,
            (false, false) => SheetKind::Blank,
            (_, true) => SheetKind::Picture,
        }
    }

    /// Есть ли у страницы текстовый слой с хотя бы одним словом.
    pub fn has_text_layer(&self) -> AppResult<bool> {
        Ok(!self.text_words()?.is_empty())
    }

    /// Слова скрытого текстового слоя в пикселях страницы.
    ///
    /// Слой DjVu — дерево «страница → колонка → область → абзац → строка →
    /// слово → символ». Берутся слова; строка, которую кодировщик не разбил на
    /// слова, идёт целиком — одним «словом» с текстом строки. Номер строки
    /// общий у слов одной строки: по нему собирается читаемый текст, как у
    /// движков распознавания. Страница без слоя даёт пустой список.
    pub fn text_words(&self) -> AppResult<Vec<RawWord>> {
        let layer = self
            .page
            .text_layer()
            .map_err(|error| AppError::msg(format!("Страница {}: текстовый слой повреждён — {error}", self.index() + 1)))?;
        let Some(layer) = layer else {
            return Ok(Vec::new());
        };
        let mut words = Vec::new();
        let mut line = 0u32;
        for zone in &layer.zones {
            collect_words(zone, &mut line, None, &mut words);
        }
        Ok(words)
    }

    /// Штриховая маска в полном разрешении: 1 — краска, 0 — бумага, строки
    /// выровнены по байту, старший бит первый. Ровно так же PDF хранит
    /// однобитные картинки, поэтому маска уходит в файл без перепаковки.
    ///
    /// У декодера JB2 в `djvu-rs` есть предохранитель от вредоносных файлов:
    /// на один символ — 16 миллионов пикселей, на страницу — 64 миллиона
    /// работы (уточнённый пиксель стоит как четыре обычных, так что для
    /// полутонной иллюстрации это те же 16 миллионов), на лист — 64 миллиона
    /// пикселей. Упирается в него не текст (газетная полоса в 600 dpi — около
    /// 10 миллионов), а полутон: `cjb2` склеивает мелкие точки растра в
    /// символы-клетки, и иллюстрация на листе A4 в 600 dpi набирает их на 40 с
    /// лишним миллионов. Одна большая компонента — рамка, сетка таблицы — сюда
    /// не попадает: `cjb2` дробит её сам. Файл при этом цел, и сообщение
    /// говорит именно это.
    pub fn mask(&self) -> AppResult<Option<Bitmap>> {
        let number = self.index() + 1;
        self.page.extract_mask().map_err(|error| match error {
            DocError::Jb2(Jb2Error::ImageTooLarge) => AppError::msg(format!(
                // Перенос строки в коде — через `\`: иначе отступ уехал бы в
                // само сообщение, и человек увидел бы дыру посреди фразы.
                "Страница {number}: маска крупнее, чем берётся раскодировать djvu-rs \
                 (не больше 64 млн пикселей работы на страницу, уточнение считается \
                 за четыре). Так бывает с полутоновыми иллюстрациями, отсканированными \
                 в 600 dpi"
            )),
            other => AppError::msg(format!("Страница {number}: маска не декодируется — {other}")),
        })
    }

    /// Лист, разобранный на слои так, как он лежит в файле: маска в полном
    /// разрешении, фон и цвет краски — в своём, пониженном.
    ///
    /// Так DjVu и хранит скан: `BG44` обычно втрое мельче листа, `FG44` — в
    /// двенадцать раз. Нарисовать всё в одну картинку значит растянуть фон до
    /// разрешения маски и пережать в JPEG вместе с текстом: файл растёт в
    /// десятки раз, а буквы мылятся. Слоями PDF выходит того же порядка, что и
    /// DjVu, а текст остаётся однобитным и резким.
    ///
    /// `None` — лист так не раскладывается, и его надо рисовать целиком: нет
    /// маски; фон или краска в JPEG (`BGjp`, `FGjp`) или в старых форматах
    /// (`BM44`, `PM44`); палитра `FGbz` из нескольких цветов — у каждой буквы
    /// тогда свой цвет, а разнести их по слоям можно только через карту
    /// символов на каждый пиксель, это десятки мегабайт на лист; размер слоя
    /// не делит лист нацело.
    pub fn layers(&self) -> AppResult<Option<Layers>> {
        let number = self.index() + 1;
        let ids = self.page.chunk_ids();
        let has = |id: &[u8; 4]| ids.iter().any(|chunk| chunk == id);
        if !(has(b"Sjbz") || has(b"Smmr")) || has(b"BGjp") || has(b"FGjp") || has(b"BM44") || has(b"PM44") {
            return Ok(None);
        }
        let page_size = (self.width(), self.height());

        let ink = if has(b"FG44") {
            let foreground = self
                .page
                .extract_foreground()
                .map_err(|error| AppError::msg(format!("Страница {number}: цвет краски не декодируется — {error}")))?;
            match foreground.and_then(|pixmap| Layer::of(pixmap, page_size)) {
                Some(layer) => Ink::Image(layer),
                None => return Ok(None),
            }
        } else if let Some(data) = self.page.raw_chunk(b"FGbz") {
            match djvu_rs::fgbz_encode::decode_fgbz(data) {
                Ok((palette, _)) => match one_colour(&palette) {
                    Some(colour) => Ink::Solid(colour),
                    None => return Ok(None),
                },
                Err(_) => return Ok(None),
            }
        } else {
            Ink::Solid([0, 0, 0])
        };

        let background = if has(b"BG44") {
            // `decoded_bg44` молчит об ошибке, отдавая `None`, — отличаем её
            // от отсутствия фона по чанкам. Рисовать целиком такой лист всё
            // равно правильнее: щадящая отрисовка возьмёт то, что уцелело.
            let Some(wavelet) = self.page.decoded_bg44() else {
                return Ok(None);
            };
            // Тот же потолок, что у отрисовки: фон в полном разрешении на
            // большом листе — это сотни мегабайт в RGBA. Такой лист пойдёт
            // прежним путём, где разрешение ограничивает сам движок.
            if u64::from(wavelet.width) * u64::from(wavelet.height) > MAX_RENDER_PIXELS {
                return Ok(None);
            }
            let pixmap = wavelet
                .to_rgb()
                .map_err(|error| AppError::msg(format!("Страница {number}: фон не декодируется — {error}")))?;
            match Layer::of(pixmap, page_size) {
                Some(layer) => Some(layer),
                None => return Ok(None),
            }
        } else {
            None
        };

        let Some(mask) = self.mask()? else {
            return Ok(None);
        };
        Ok(Some(Layers { mask, background, ink }))
    }

    /// Рисует страницу в исходной ориентации, не выше `max_dpi`.
    ///
    /// Движку заказывается только тот размер, в котором он не искажает лист
    /// (см. [`Drawing::plan`]), а до нужного растр уменьшается здесь же,
    /// усреднением по площади.
    ///
    /// Повреждённые слои не роняют страницу: движок берёт то, что успел
    /// раскодировать, а что именно пропущено — в [`Rendered::recovered`].
    /// Картинка без цвета приходит полутоновой: байт на пиксель вместо трёх.
    pub fn render(&self, max_dpi: u32) -> AppResult<Rendered> {
        let target = render_size(self.width(), self.height(), self.dpi(), max_dpi);
        let plan = Drawing::plan(self.width(), self.height(), target);
        let (width, height) = plan.draw;
        let options = RenderOptions {
            width,
            height,
            // Поворот из заголовка гасится встречным: лист нужен таким, каким
            // он лежит в файле (см. «Координаты» в заголовке модуля).
            rotation: cancel(self.page.rotation()),
            permissive: true,
            ..Default::default()
        };
        // `RenderRequest` — новая форма вызова движка: он держит разбор
        // страницы и отчёт о пропущенных слоях, а не отдельная функция.
        let (pixmap, report) = djvu_render::RenderRequest::new(options)
            .pixmap_with_report(&self.page)
            .map_err(|error| AppError::msg(format!("Страница {}: не отрисовывается — {error}", self.index() + 1)))?;
        if pixmap.width != width || pixmap.height != height || pixmap.data.is_empty() {
            return Err(AppError::msg(format!(
                "Страница {}: движок вернул растр {}×{} вместо {width}×{height}",
                self.index() + 1,
                pixmap.width,
                pixmap.height
            )));
        }
        let (out_w, out_h) = plan.out;
        let data = if plan.out == plan.draw {
            pixmap.data
        } else {
            let shrunk = shrink_by_area(&pixmap.data, plan.draw, plan.ratio, plan.out);
            // Растр движка отпускаем сразу: у листа A4 в 600 dpi это 139 МБ.
            drop(pixmap);
            shrunk
        };
        let number = self.index() + 1;
        Ok(Rendered {
            image: rgba_into_image(data, out_w, out_h),
            recovered: report
                .recoveries
                .into_iter()
                .map(|r| format!("Страница {number}: пропущен слой «{}» — {}", layer_name(r.layer), r.detail))
                .collect(),
        })
    }
}

/// Отрисованная страница.
pub struct Rendered {
    /// RGB или, если цвета на листе нет, полутон — в исходной ориентации.
    pub image: DynamicImage,
    /// Что движок пропустил, чтобы не отказаться от страницы целиком, —
    /// готовыми фразами для примечаний.
    pub recovered: Vec<String>,
}

/// Лист по слоям — см. [`DjvuSheet::layers`].
pub struct Layers {
    /// Штриховая маска в полном разрешении: 1 — краска.
    pub mask: Bitmap,
    /// Фон; `None` — бумага белая.
    pub background: Option<Layer>,
    /// Чем закрашена маска.
    pub ink: Ink,
}

/// Слой мельче листа в целое число раз.
pub struct Layer {
    /// RGB или полутон, если цвета в слое нет.
    pub image: DynamicImage,
    /// Во сколько раз слой мельче листа. Пиксель слоя накрывает квадрат
    /// `reduction × reduction` пикселей листа от левого верхнего угла, так
    /// что последний ряд может выступать за край листа.
    pub reduction: u32,
}

impl Layer {
    fn of(pixmap: djvu_rs::Pixmap, page: (u32, u32)) -> Option<Layer> {
        let reduction = reduction(page, (pixmap.width, pixmap.height))?;
        Some(Layer {
            image: rgba_into_image(pixmap.data, pixmap.width, pixmap.height),
            reduction,
        })
    }
}

/// Цвет краски.
pub enum Ink {
    /// Вся краска одного цвета.
    Solid([u8; 3]),
    /// Цвет по месту — передний план `FG44`.
    Image(Layer),
}

/// Во сколько раз слой мельче листа: слой шириной `ceil(W / r)` при целом `r`.
/// Так размер слоя считает DjVuLibre, перебирая `r` до 16 (`compute_red`).
fn reduction(page: (u32, u32), layer: (u32, u32)) -> Option<u32> {
    (1..=16).find(|&r| page.0.div_ceil(r) == layer.0 && page.1.div_ceil(r) == layer.1)
}

/// Цвет палитры, если он в ней по сути один. Кодировщики пишут `FGbz` и для
/// чёрного текста — несколькими почти одинаковыми оттенками, отсюда допуск.
fn one_colour(palette: &[djvu_rs::fgbz_encode::FgbzColor]) -> Option<[u8; 3]> {
    let Some(first) = palette.first() else {
        return Some([0, 0, 0]);
    };
    let close = |a: u8, b: u8| a.abs_diff(b) <= 24;
    if !palette.iter().all(|c| close(c.r, first.r) && close(c.g, first.g) && close(c.b, first.b)) {
        return None;
    }
    let mean = |channel: fn(&djvu_rs::fgbz_encode::FgbzColor) -> u8| {
        (palette.iter().map(|c| channel(c) as u32).sum::<u32>() / palette.len() as u32) as u8
    };
    Some([mean(|c| c.r), mean(|c| c.g), mean(|c| c.b)])
}

fn layer_name(layer: RecoveredLayer) -> &'static str {
    match layer {
        RecoveredLayer::Background => "фон",
        RecoveredLayer::Foreground => "цвет текста",
        RecoveredLayer::Mask => "маска",
        RecoveredLayer::ForegroundPalette => "палитра",
    }
}

/// Встречный поворот: вместе с поворотом из `INFO` даёт ноль.
fn cancel(rotation: Rotation) -> UserRotation {
    match rotation {
        Rotation::None => UserRotation::None,
        Rotation::Cw90 => UserRotation::Ccw90,
        Rotation::Rot180 => UserRotation::Rot180,
        Rotation::Ccw90 => UserRotation::Cw90,
    }
}

/// Размер растра: не выше `max_dpi` и не больше [`MAX_RENDER_PIXELS`].
/// Увеличивать выше родного разрешения незачем — деталей не прибавится.
fn render_size(width: u32, height: u32, dpi: u32, max_dpi: u32) -> (u32, u32) {
    let mut scale = if max_dpi > 0 && max_dpi < dpi {
        max_dpi as f64 / dpi as f64
    } else {
        1.0
    };
    let pixels = width as f64 * height as f64 * scale * scale;
    if pixels > MAX_RENDER_PIXELS as f64 {
        scale *= (MAX_RENDER_PIXELS as f64 / pixels).sqrt();
    }
    (
        ((width as f64 * scale).round() as u32).max(1),
        ((height as f64 * scale).round() as u32).max(1),
    )
}

/// План отрисовки листа: что заказать движку и во что это уменьшить.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Drawing {
    /// Размер, который получит движок.
    draw: (u32, u32),
    /// Размер картинки на выходе.
    out: (u32, u32),
    /// Сколько пикселей растра движка приходится на пиксель результата по
    /// каждой оси. Считается от **родного** размера страницы, а не делением
    /// `draw` на `out`: при нечётной стороне половинный растр не добирает до
    /// края полпикселя, и деление размеров дало бы чуть другой масштаб.
    ratio: (f64, f64),
}

impl Drawing {
    /// Выбирает размер, в котором движок рисует лист **без искажений**.
    ///
    /// `djvu-rs` переводит пиксель результата в координату источника шагом
    /// `fx_step = родная_ширина · 16 / ширина_растра`, и шаг этот — целое
    /// число шестнадцатых долей пикселя (`composite_rows` в
    /// `djvu_render.rs`). Дробный остаток отбрасывается, а ошибка копится по
    /// всей строке: при уменьшении до 0,6 шаг 26,67/16 превращается в 26/16 —
    /// картинка растянута на 2,6 %, и у дальнего угла это десятки пикселей.
    /// Точны только размеры, при которых `16 · родной / заказанный` — целое:
    /// родной (шаг ровно 16) и половина (32), а у нечётной стороны половина
    /// считается делением нацело, и последний столбец источника в растр не
    /// попадает — полпикселя у края, невидимые после уменьшения.
    ///
    /// Четверть и восьмая точны так же, но с них движок подменяет маску её
    /// «максимумом по блоку 4×4» (`resolve_sub4_mask`), и текст жирнеет.
    /// Поэтому они берутся только тогда, когда половина не лезет в
    /// [`MAX_RENDER_PIXELS`], — то есть на листах свыше 160 миллионов
    /// пикселей, каких в книгах не бывает.
    fn plan(width: u32, height: u32, target: (u32, u32)) -> Drawing {
        // Заказанный размер точен, если шаг компоновщика выходит целым.
        let exact = |shift: u32| -> Option<(u32, u32)> {
            let size = (width >> shift, height >> shift);
            let step = ENGINE_FRAC << shift;
            let whole = |native: u32, drawn: u32| drawn > 0 && (native as u64 * ENGINE_FRAC) / drawn as u64 == step;
            let fits = (size.0 as u64) * (size.1 as u64) <= MAX_RENDER_PIXELS;
            (whole(width, size.0) && whole(height, size.1) && fits).then_some(size)
        };
        // Единица запаса — на округление: у нечётной стороны половина ровно
        // на пиксель мельче целевого размера, и гонять из-за этого родной
        // растр незачем.
        let covers = |size: (u32, u32)| size.0 + 1 >= target.0 && size.1 + 1 >= target.1;

        let (shift, draw) = (0..=1)
            .rev()
            .filter_map(|shift| exact(shift).map(|size| (shift, size)))
            .find(|&(_, size)| covers(size))
            // Лист так велик, что и половина не лезет в предел пикселей:
            // берём самый крупный размер, который лезет. Он будет мельче
            // заказанного — но целым, а не растянутым.
            .or_else(|| (0..=3).find_map(|shift| exact(shift).map(|size| (shift, size))))
            // Не нашлось вовсе (страница в миллиарды пикселей) — пусть
            // рисует прямо в целевой размер, как рисовал раньше.
            .unwrap_or((0, target));

        // Уменьшаем, только если движок нарисовал заметно крупнее заказанного.
        let out = if draw.0 <= target.0 + 1 && draw.1 <= target.1 + 1 { draw } else { target };
        let step = (1u32 << shift) as f64;
        Drawing {
            draw,
            out,
            ratio: (
                width as f64 / (out.0 as f64 * step),
                height as f64 / (out.1 as f64 * step),
            ),
        }
    }
}

/// Доли пикселей источника, попадающие в один пиксель результата.
struct Span {
    first: u32,
    weights: Vec<f32>,
}

/// Раскладка одной оси: какой пиксель результата из каких пикселей источника
/// складывается. Вес — доля площади, веса нормированы, поэтому у края, где
/// след пикселя вылезает за растр, усредняется то, что есть.
fn spans(source: u32, ratio: f64, out: u32) -> Vec<Span> {
    let last = source as f64;
    (0..out)
        .map(|index| {
            let lo = (index as f64 * ratio).clamp(0.0, last - 1.0);
            let hi = ((index as f64 + 1.0) * ratio).clamp(lo + f64::EPSILON, last);
            let first = lo.floor() as u32;
            let end = (hi.ceil() as u32).clamp(first + 1, source);
            let mut weights: Vec<f32> = (first..end)
                .map(|pixel| (((pixel + 1) as f64).min(hi) - (pixel as f64).max(lo)).max(0.0) as f32)
                .collect();
            let sum: f32 = weights.iter().sum();
            if sum > 0.0 {
                weights.iter_mut().for_each(|weight| *weight /= sum);
            } else {
                weights = vec![1.0];
            }
            Span { first, weights }
        })
        .collect()
}

/// Уменьшает растр RGBA усреднением по площади — то же, что делает
/// `ddjvu -size=…`, и то, чего не умеет сделать без искажений сам `djvu-rs`.
///
/// Складывается всё в один проход по строкам источника: сначала строки
/// суммируются по вертикали в буфер шириной с источник, затем он свёртывается
/// по горизонтали в строку результата. Лишней памяти — одна такая строка
/// (у листа A4 в 600 dpi это 60 КБ), а не промежуточная картинка: у
/// `image::imageops::resize` она в RGBA из чисел с плавающей точкой, то есть
/// 16 байт на пиксель — 278 МБ на том же листе.
///
/// Альфа у страниц DjVu всегда 255, поэтому канал не усредняется, а ставится
/// сразу. Полутон остаётся полутоном: у равных каналов равны и суммы.
fn shrink_by_area(src: &[u8], (src_w, src_h): (u32, u32), (ratio_x, ratio_y): (f64, f64), (out_w, out_h): (u32, u32)) -> Vec<u8> {
    let (src_w, src_h) = (src_w as usize, src_h as usize);
    let (out_w, out_h) = (out_w as usize, out_h as usize);
    let xs = spans(src_w as u32, ratio_x, out_w as u32);
    let ys = spans(src_h as u32, ratio_y, out_h as u32);

    let mut out = vec![255u8; out_w * out_h * 4];
    let mut row = vec![0f32; src_w * 3];
    for (index, span) in ys.iter().enumerate() {
        row.fill(0.0);
        for (offset, weight) in span.weights.iter().enumerate() {
            let line = &src[(span.first as usize + offset) * src_w * 4..][..src_w * 4];
            for (pixel, source) in row.chunks_exact_mut(3).zip(line.chunks_exact(4)) {
                for channel in 0..3 {
                    pixel[channel] += weight * source[channel] as f32;
                }
            }
        }
        let line = &mut out[index * out_w * 4..][..out_w * 4];
        for (pixel, span) in line.chunks_exact_mut(4).zip(&xs) {
            let mut sum = [0f32; 3];
            for (offset, weight) in span.weights.iter().enumerate() {
                let source = &row[(span.first as usize + offset) * 3..][..3];
                for channel in 0..3 {
                    sum[channel] += weight * source[channel];
                }
            }
            for channel in 0..3 {
                pixel[channel] = (sum[channel] + 0.5).clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

/// RGBA от движка → картинка `image`, в том же буфере.
///
/// Альфа у страниц DjVu всегда 255, и её можно просто выбросить. Байты
/// сдвигаются к началу буфера, после чего хвост отрезается: второй буфер
/// рядом с первым на странице A4 при 300 dpi стоил бы ещё 26 МБ на пике.
/// Если цвета на листе нет вовсе (все три канала равны), буфер ужимается ещё
/// раз — до байта на пиксель.
pub fn rgba_into_image(mut data: Vec<u8>, width: u32, height: u32) -> DynamicImage {
    let pixels = width as usize * height as usize;
    debug_assert_eq!(data.len(), pixels * 4);

    let grey = data.chunks_exact(4).all(|px| px[0] == px[1] && px[1] == px[2]);
    if grey {
        for index in 0..pixels {
            data[index] = data[index * 4];
        }
        data.truncate(pixels);
        data.shrink_to_fit();
        return DynamicImage::ImageLuma8(GrayImage::from_raw(width, height, data).expect("размер сверен"));
    }

    // Запись всегда отстаёт от чтения (3·i ≤ 4·i), поэтому сдвиг к началу
    // буфера ничего непрочитанного не затирает.
    for index in 0..pixels {
        let (from, to) = (index * 4, index * 3);
        data[to] = data[from];
        data[to + 1] = data[from + 1];
        data[to + 2] = data[from + 2];
    }
    data.truncate(pixels * 3);
    data.shrink_to_fit();
    DynamicImage::ImageRgb8(RgbImage::from_raw(width, height, data).expect("размер сверен"))
}

// ---------------------------------------------------------------------------
// Текстовый слой
// ---------------------------------------------------------------------------

/// Обходит дерево зон. `current` — номер строки, если мы уже внутри неё.
fn collect_words(zone: &TextZone, next_line: &mut u32, current: Option<u32>, out: &mut Vec<RawWord>) {
    let mut fresh_line = || {
        let id = *next_line;
        *next_line += 1;
        id
    };
    match zone.kind {
        TextZoneKind::Word | TextZoneKind::Character => {
            let line = current.unwrap_or_else(fresh_line);
            push_word(zone, line, out);
        }
        TextZoneKind::Line => {
            let line = fresh_line();
            if zone.children.iter().any(|child| child.kind == TextZoneKind::Word) {
                for child in &zone.children {
                    collect_words(child, next_line, Some(line), out);
                }
            } else {
                // Строка без слов (или из одних символов) — одним куском:
                // по символу на «слово» потерялись бы пробелы.
                push_word(zone, line, out);
            }
        }
        _ if zone.children.is_empty() => {
            let line = fresh_line();
            push_word(zone, line, out);
        }
        _ => {
            for child in &zone.children {
                collect_words(child, next_line, None, out);
            }
        }
    }
}

fn push_word(zone: &TextZone, line: u32, out: &mut Vec<RawWord>) {
    let mut text = clean_text(&zone.text);
    if text.is_empty() {
        // Бывает, что текст лежит только у символов внутри слова.
        text = clean_text(&zone.children.iter().map(|c| c.text.as_str()).collect::<String>());
    }
    if text.is_empty() || zone.rect.width == 0 || zone.rect.height == 0 {
        return;
    }
    out.push(RawWord {
        text,
        left: zone.rect.x as f32,
        top: zone.rect.y as f32,
        width: zone.rect.width as f32,
        height: zone.rect.height as f32,
        line,
        confidence: None,
    });
}

/// Текст зоны без разделителей DjVu.
///
/// Слой хранит границы зон управляющими символами (`\x1d` — колонка, `\x1f` —
/// абзац, `\x0b` — строка и т. п.). В тексте документа им не место: в PDF они
/// превратились бы в «квадратики» при копировании. Пробелы по краям тоже
/// лишние, а внутренние серии схлопываются в один.
fn clean_text(text: &str) -> String {
    text.split(|c: char| c.is_control() || c.is_whitespace())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use djvu_rs::text::Rect;

    fn zone(kind: TextZoneKind, rect: (u32, u32, u32, u32), text: &str, children: Vec<TextZone>) -> TextZone {
        TextZone {
            kind,
            rect: Rect {
                x: rect.0,
                y: rect.1,
                width: rect.2,
                height: rect.3,
            },
            text: text.into(),
            children,
        }
    }

    fn words_of(zones: Vec<TextZone>) -> Vec<RawWord> {
        let mut out = Vec::new();
        let mut line = 0;
        for z in &zones {
            collect_words(z, &mut line, None, &mut out);
        }
        out
    }

    #[test]
    fn words_keep_their_boxes_and_share_the_line_number() {
        let line = zone(
            TextZoneKind::Line,
            (10, 20, 300, 40),
            "Привет мир",
            vec![
                zone(TextZoneKind::Word, (10, 20, 120, 40), "Привет ", vec![]),
                zone(TextZoneKind::Word, (150, 22, 80, 36), "мир\u{1f}", vec![]),
            ],
        );
        let second = zone(
            TextZoneKind::Line,
            (10, 80, 100, 40),
            "дальше",
            vec![zone(TextZoneKind::Word, (10, 80, 100, 40), "дальше", vec![])],
        );
        let page = zone(
            TextZoneKind::Page,
            (0, 0, 1000, 1000),
            "",
            vec![zone(TextZoneKind::Para, (10, 20, 300, 100), "", vec![line, second])],
        );
        let words = words_of(vec![page]);
        let texts: Vec<&str> = words.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(texts, ["Привет", "мир", "дальше"]);
        assert_eq!((words[1].left, words[1].top, words[1].width, words[1].height), (150.0, 22.0, 80.0, 36.0));
        assert_eq!(words[0].line, words[1].line);
        assert_ne!(words[1].line, words[2].line);
    }

    #[test]
    fn a_line_without_words_goes_whole() {
        let chars = "ab"
            .chars()
            .enumerate()
            .map(|(i, c)| zone(TextZoneKind::Character, (i as u32 * 10, 0, 10, 20), &c.to_string(), vec![]))
            .collect();
        let line = zone(TextZoneKind::Line, (0, 0, 20, 20), "a b", chars);
        let words = words_of(vec![line]);
        assert_eq!(words.len(), 1);
        assert_eq!(words[0].text, "a b");
    }

    #[test]
    fn a_word_with_text_only_in_its_characters_is_not_lost() {
        let chars = vec![
            zone(TextZoneKind::Character, (0, 0, 10, 20), "д", vec![]),
            zone(TextZoneKind::Character, (10, 0, 10, 20), "а", vec![]),
        ];
        let word = zone(TextZoneKind::Word, (0, 0, 20, 20), "", chars);
        assert_eq!(words_of(vec![word])[0].text, "да");
    }

    #[test]
    fn empty_and_degenerate_zones_are_skipped() {
        let words = words_of(vec![
            zone(TextZoneKind::Word, (0, 0, 10, 10), " \u{1d} ", vec![]),
            zone(TextZoneKind::Word, (0, 0, 0, 10), "ноль", vec![]),
        ]);
        assert!(words.is_empty());
    }

    #[test]
    fn bookmarks_resolve_numbers_names_and_ignore_the_outside() {
        let pages = vec!["p0001.djvu".to_string(), "p0002.djvu".to_string(), "p0003.djvu".to_string()];
        assert_eq!(bookmark_target("#3", &pages), Some(2));
        assert_eq!(bookmark_target("#page=2", &pages), Some(1));
        assert_eq!(bookmark_target("#page_2", &pages), Some(1));
        assert_eq!(bookmark_target("#p0002.djvu", &pages), Some(1));
        assert_eq!(bookmark_target("#0", &pages), Some(0));
        assert_eq!(bookmark_target("https://example.org/#3", &pages), None);
        assert_eq!(bookmark_target("#глава", &pages), None);
    }

    #[test]
    fn render_size_respects_dpi_and_the_pixel_ceiling() {
        // 600 dpi A4 при пределе 300 dpi — вдвое меньше по каждой стороне.
        assert_eq!(render_size(4960, 7016, 600, 300), (2480, 3508));
        // Выше родного не растягиваем.
        assert_eq!(render_size(2480, 3508, 300, 600), (2480, 3508));
        // A0 при 300 dpi не пролезает в предел пикселей.
        let (w, h) = render_size(9933, 14043, 300, 300);
        assert!((w as u64) * (h as u64) <= MAX_RENDER_PIXELS);
        assert!((w as f32 / h as f32 - 9933.0 / 14043.0).abs() < 0.001);
    }

    #[test]
    fn the_engine_is_asked_only_for_sizes_it_gets_right() {
        // 500 dpi, лист из публичного корпуса: точен только родной размер,
        // а до 300 dpi лист доводится уменьшением.
        let plan = Drawing::plan(2346, 3140, (1407, 1884));
        assert_eq!((plan.draw, plan.out), ((2346, 3140), (1407, 1884)));
        assert!((plan.ratio.0 - 2346.0 / 1407.0).abs() < 1e-9, "{:?}", plan.ratio);

        // 600 dpi при пределе 300: половина — ровно то, что нужно.
        let plan = Drawing::plan(4960, 7016, (2480, 3508));
        assert_eq!((plan.draw, plan.out), ((2480, 3508), (2480, 3508)));

        // Нечётная сторона: половина на пиксель мельче заказанного и идёт
        // как есть — родной растр ради одного пикселя гонять незачем.
        let plan = Drawing::plan(2001, 2401, (1001, 1201));
        assert_eq!((plan.draw, plan.out), ((1000, 1200), (1000, 1200)));

        // 1200 dpi: движку — половина, остальное уменьшаем сами.
        let plan = Drawing::plan(1201, 1501, (300, 375));
        assert_eq!((plan.draw, plan.out), ((600, 750), (300, 375)));
        assert!((plan.ratio.0 - 1201.0 / 600.0).abs() < 1e-9, "{:?}", plan.ratio);

        // Крошечная страница: у половины шаг выходит дробным (16·33/16 = 33,
        // а не 32) — значит, только родной размер.
        assert_eq!(Drawing::plan(33, 40, (16, 20)).draw, (33, 40));

        // A0 при 300 dpi: родной растр не лезет в предел пикселей, а половина
        // мельче заказанного — берём её, целую, а не растянутую.
        let target = render_size(9933, 14043, 300, 300);
        let plan = Drawing::plan(9933, 14043, target);
        assert_eq!(plan.draw, (4966, 7021));
        assert_eq!(plan.out, plan.draw);
    }

    #[test]
    fn shrinking_averages_by_area_and_leaves_the_picture_in_place() {
        // Три пикселя в два: средний делится поровну.
        let src = vec![0, 0, 0, 255, 120, 120, 120, 255, 240, 240, 240, 255];
        let out = shrink_by_area(&src, (3, 1), (1.5, 1.0), (2, 1));
        assert_eq!(out, vec![40, 40, 40, 255, 200, 200, 200, 255]);

        // Полоса краски 60…65 при уменьшении 2,5:1 обязана лечь ровно на
        // 25,0 — усреднение не имеет права двигать картинку.
        let (src_w, out_w) = (100usize, 40usize);
        let mut src = vec![255u8; src_w * 4];
        for pixel in src[60 * 4..65 * 4].chunks_exact_mut(4) {
            pixel[..3].fill(0);
        }
        let out = shrink_by_area(&src, (src_w as u32, 1), (2.5, 1.0), (out_w as u32, 1));
        let (mut ink, mut moment) = (0.0f64, 0.0f64);
        for (index, pixel) in out.chunks_exact(4).enumerate() {
            let weight = 255.0 - pixel[0] as f64;
            ink += weight;
            moment += weight * (index as f64 + 0.5);
        }
        assert!((moment / ink - 25.0).abs() < 0.001, "центр полосы {}", moment / ink);
    }

    #[test]
    fn rgba_turns_into_rgb_or_grey_in_place() {
        let colour = vec![10, 20, 30, 255, 40, 50, 60, 255];
        match rgba_into_image(colour, 2, 1) {
            DynamicImage::ImageRgb8(img) => assert_eq!(img.into_raw(), vec![10, 20, 30, 40, 50, 60]),
            other => panic!("ждали RGB, пришло {:?}", other.color()),
        }
        let grey = vec![7, 7, 7, 255, 200, 200, 200, 255];
        match rgba_into_image(grey, 2, 1) {
            DynamicImage::ImageLuma8(img) => assert_eq!(img.into_raw(), vec![7, 200]),
            other => panic!("ждали полутон, пришло {:?}", other.color()),
        }
    }

    #[test]
    fn rotation_is_cancelled_by_its_opposite() {
        for rotation in [Rotation::None, Rotation::Cw90, Rotation::Rot180, Rotation::Ccw90] {
            let steps = |r: Rotation| match r {
                Rotation::None => 0,
                Rotation::Cw90 => 1,
                Rotation::Rot180 => 2,
                Rotation::Ccw90 => 3,
            };
            let user = match cancel(rotation) {
                UserRotation::None => 0,
                UserRotation::Cw90 => 1,
                UserRotation::Rot180 => 2,
                UserRotation::Ccw90 => 3,
            };
            assert_eq!((steps(rotation) + user) % 4, 0, "{rotation:?}");
        }
    }
}
