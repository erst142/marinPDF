//! Геометрия страницы: поиск четырёх углов листа, выпрямление перспективы и
//! устранение наклона строк.
//!
//! ## Почему `imageproc`, а не биндинги OpenCV
//!
//! Всё, что нужно этому модулю, в `imageproc` уже есть: `canny` для краёв,
//! `find_contours` для контуров, `Projection::from_control_points` — прямой
//! аналог `warpPerspective`, и бикубическая интерполяция при переносе пикселей.
//! Биндинги `opencv` потребовали бы установленной системной библиотеки на
//! 200 МБ и LLVM для генерации обвязки, то есть сломали бы обычную `cargo
//! build`. Выигрыша при этом никакого: перечисленные операции — не то место,
//! где OpenCV даёт что-то недостижимое.
//!
//! ## Порядок обработки
//!
//! Снимок документа приходит с двумя разными искажениями, и лечить их надо по
//! очереди. Сначала перспектива: камеру редко держат строго над листом, поэтому
//! прямоугольник страницы виден как четырёхугольник общего вида. После
//! выпрямления остаётся мелкий поворот — лист лежал под небольшим углом. Его
//! убираем отдельно, уже по строкам текста.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use image::{DynamicImage, GrayImage, ImageDecoder, ImageReader, Luma, RgbImage};
use imageproc::geometric_transformations::{Border, Interpolation, Projection};
use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};
use crate::imaging;

/// Открывает снимок, применяя поворот, записанный камерой.
///
/// `image::open` отдаёт пиксели **как они лежат в файле** и метку `Orientation`
/// из EXIF не применяет. Телефоны почти всегда снимают матрицей в одном
/// положении и записывают в неё не повёрнутый кадр, а метку «покажи это
/// повёрнутым на четверть». Программа просмотра метку читает, а наше ядро —
/// нет, и вертикально снятый лист приезжал в обработку лежащим на боку.
///
/// Проявлялось это не там, где причина. Пока показан весь кадр, наклон
/// списывают на съёмку; но стоит найти границы и выпрямить перспективу, как в
/// ленте оказывается лист, лежащий поперёк, — и выглядит это как поломка
/// поворота, а не чтения файла. Заодно набок ложился и готовый PDF.
///
/// Поэтому снимки в сканере открываются только отсюда. Формат без EXIF
/// (PNG, BMP) честно вернёт «без преобразований», так что путь один на всех.
pub fn open_photo(path: &Path) -> AppResult<DynamicImage> {
    let describe = |what: &str, error: String| {
        AppError::msg(format!(
            "Не удалось {what} «{}»: {error}",
            path.file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_else(|| path.display().to_string())
        ))
    };

    // Файл читается целиком: заголовок JPEG надо проверить до декодера (см.
    // `imaging::jpeg_misread_by_zune`), а в памяти снимок и так окажется
    // многократно большим — уже разжатым.
    let bytes = std::fs::read(path).map_err(|e| describe("открыть", e.to_string()))?;
    imaging::check_readable(&bytes).map_err(|e| describe("прочитать", e.to_string()))?;

    let reader = ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| describe("определить формат", e.to_string()))?;

    let mut decoder = reader
        .into_decoder()
        .map_err(|e| describe("разобрать", e.to_string()))?;

    // Метку читаем **до** чтения пикселей: декодер отдаётся в `from_decoder`
    // по значению и после этого недоступен.
    //
    // Испорченный EXIF — не повод отказывать в снимке: не разобрали метку,
    // значит показываем как есть, ровно как делали раньше.
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);

    let mut image =
        DynamicImage::from_decoder(decoder).map_err(|e| describe("прочитать", e.to_string()))?;
    image.apply_orientation(orientation);
    Ok(image)
}

// ---------------------------------------------------------------------------
// Кэш распакованных снимков
// ---------------------------------------------------------------------------

/// Сколько снимков держим распакованными.
///
/// Сканер работает с одной страницей за раз, но анализ, предпросмотр, фильтр,
/// лупа и сборка страницы ходят по одному и тому же файлу. Четыре снимка по
/// 36 МБ — это уже 144 МБ, и держать больше незачем: место отнимается у всего
/// остального.
const PHOTO_CACHE_SIZE: usize = 4;

/// Отпечаток файла: размер и время изменения.
///
/// Снимок, перезаписанный на месте, кэш обязан не отдать: по одному пути
/// файл может быть и старым, и новым.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PhotoStamp {
    size: u64,
    modified: u64,
}

fn photo_cache() -> &'static Mutex<Vec<(PathBuf, PhotoStamp, Arc<DynamicImage>)>> {
    static CACHE: OnceLock<Mutex<Vec<(PathBuf, PhotoStamp, Arc<DynamicImage>)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Vec::new()))
}

fn stamp_of(path: &Path) -> AppResult<PhotoStamp> {
    let meta = std::fs::metadata(path).map_err(|e| {
        AppError::msg(format!(
            "Снимок «{}» не читается: {e}",
            path.file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_else(|| path.display().to_string())
        ))
    })?;
    let modified = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|delta| delta.as_nanos() as u64)
        .unwrap_or(0);
    Ok(PhotoStamp {
        size: meta.len(),
        modified,
    })
}

/// Открывает снимок, беря распакованный из кэша, если файл тот же.
///
/// Декодирование JPEG на снимке с телефона занимает секунды, а открыть его
/// приходится много раз подряд: анализ, предпросмотр, фильтр, лупа, сборка.
/// Каждый раз файл читался и разжимался заново, и на снимке это была самая
/// долгая часть — интерфейс выглядел зависшим.
pub fn open_photo_cached(path: &Path) -> AppResult<Arc<DynamicImage>> {
    let stamp = stamp_of(path)?;

    // Замок берётся ненадолго: декодирование идёт без него, иначе второй
    // поток ждал бы конца чужой работы.
    {
        let mut cache = photo_cache()
            .lock()
            .map_err(|_| AppError::msg("Кэш снимков занят"))?;
        if let Some(position) = cache
            .iter()
            .position(|(cached, cached_stamp, _)| cached == path && *cached_stamp == stamp)
        {
            let entry = cache.remove(position);
            let image = entry.2.clone();
            cache.insert(0, entry);
            return Ok(image);
        }
    }

    let image = Arc::new(open_photo(path)?);
    let mut cache = photo_cache()
        .lock()
        .map_err(|_| AppError::msg("Кэш снимков занят"))?;
    cache.insert(0, (path.to_path_buf(), stamp, image.clone()));
    cache.truncate(PHOTO_CACHE_SIZE);
    Ok(image)
}

// ---------------------------------------------------------------------------
// Точки и четырёхугольники
// ---------------------------------------------------------------------------

/// Точка в координатах изображения: начало отсчёта — левый верхний угол.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    pub fn new(x: f32, y: f32) -> Point {
        Point { x, y }
    }

    fn distance(self, other: Point) -> f32 {
        ((self.x - other.x).powi(2) + (self.y - other.y).powi(2)).sqrt()
    }
}

/// Четыре угла листа в порядке обхода: левый верхний, правый верхний, правый
/// нижний, левый нижний.
///
/// Порядок обхода фиксирован не из аккуратности: соответствие «угол исходника —
/// угол результата» задаёт саму матрицу преобразования. Перепутанные местами
/// точки дадут вывернутое наизнанку изображение.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Quad {
    pub top_left: Point,
    pub top_right: Point,
    pub bottom_right: Point,
    pub bottom_left: Point,
}

impl Quad {
    /// Прямоугольник во весь кадр — запасной вариант, когда границы не найдены.
    pub fn full_frame(width: u32, height: u32) -> Quad {
        let (w, h) = (width as f32, height as f32);
        Quad {
            top_left: Point::new(0.0, 0.0),
            top_right: Point::new(w, 0.0),
            bottom_right: Point::new(w, h),
            bottom_left: Point::new(0.0, h),
        }
    }

    pub fn corners(&self) -> [Point; 4] {
        [
            self.top_left,
            self.top_right,
            self.bottom_right,
            self.bottom_left,
        ]
    }

    /// Площадь по формуле шнурования (Гаусса).
    pub fn area(&self) -> f32 {
        let c = self.corners();
        let mut sum = 0.0;
        for i in 0..4 {
            let a = c[i];
            let b = c[(i + 1) % 4];
            sum += a.x * b.y - b.x * a.y;
        }
        sum.abs() / 2.0
    }

    /// Середина четырёхугольника — среднее по четырём углам.
    ///
    /// Для выпуклой фигуры этого достаточно, чтобы отличить «внутрь» от
    /// «наружу»: точный центр тяжести здесь ничего не добавил бы, а считался
    /// бы вчетверо дольше.
    pub fn centre(&self) -> Point {
        let c = self.corners();
        Point::new(
            (c[0].x + c[1].x + c[2].x + c[3].x) / 4.0,
            (c[0].y + c[1].y + c[2].y + c[3].y) / 4.0,
        )
    }

    /// Масштабирует углы — нужен, когда границы искали на уменьшенной копии.
    pub fn scaled(&self, factor: f32) -> Quad {
        let map = |p: Point| Point::new(p.x * factor, p.y * factor);
        Quad {
            top_left: map(self.top_left),
            top_right: map(self.top_right),
            bottom_right: map(self.bottom_right),
            bottom_left: map(self.bottom_left),
        }
    }

    /// Размер выпрямленного листа.
    ///
    /// Берём максимум из пары противоположных сторон: ближняя к камере сторона
    /// на снимке всегда длиннее дальней, и ориентироваться надо на неё, иначе
    /// изображение окажется сжатым.
    ///
    /// Строго говоря, настоящие пропорции листа восстанавливаются из точек
    /// схода, но такая оценка неустойчива на почти фронтальных снимках — а это
    /// как раз большинство случаев. Ошибка максимума по сторонам при разумных
    /// углах съёмки не превышает пары процентов.
    pub fn output_size(&self) -> (u32, u32) {
        let top = self.top_left.distance(self.top_right);
        let bottom = self.bottom_left.distance(self.bottom_right);
        let left = self.top_left.distance(self.bottom_left);
        let right = self.top_right.distance(self.bottom_right);

        let width = top.max(bottom).round().max(1.0);
        let height = left.max(right).round().max(1.0);
        (width as u32, height as u32)
    }

    /// Приводит произвольный набор из четырёх точек к каноническому порядку.
    ///
    /// Сумма координат минимальна у левого верхнего угла и максимальна у
    /// правого нижнего; разность `y - x` разделяет два оставшихся. Приём
    /// работает для любого выпуклого четырёхугольника, не выродившегося в
    /// линию.
    pub fn from_unordered(points: [Point; 4]) -> Quad {
        let by_sum = |p: &Point| p.x + p.y;
        let by_diff = |p: &Point| p.y - p.x;

        let mut sorted = points;
        sorted.sort_by(|a, b| {
            by_sum(a)
                .partial_cmp(&by_sum(b))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        let top_left = sorted[0];
        let bottom_right = sorted[3];

        let mut middle = [sorted[1], sorted[2]];
        middle.sort_by(|a, b| {
            by_diff(a)
                .partial_cmp(&by_diff(b))
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        Quad {
            top_left,
            top_right: middle[0],
            bottom_right,
            bottom_left: middle[1],
        }
    }

    /// Проверяет, что четырёхугольник выпуклый и не выродился.
    ///
    /// У выпуклого обхода все векторные произведения соседних сторон имеют один
    /// знак. Самопересекающийся или «сложенный» четырёхугольник даст матрицу
    /// преобразования, которая вывернет изображение.
    pub fn is_convex(&self) -> bool {
        let c = self.corners();
        let mut positive = false;
        let mut negative = false;

        for i in 0..4 {
            let a = c[i];
            let b = c[(i + 1) % 4];
            let d = c[(i + 2) % 4];
            let cross = (b.x - a.x) * (d.y - b.y) - (b.y - a.y) * (d.x - b.x);
            if cross > 1e-3 {
                positive = true;
            } else if cross < -1e-3 {
                negative = true;
            }
            if positive && negative {
                return false;
            }
        }
        positive || negative
    }
}

// ---------------------------------------------------------------------------
// Перспективное выпрямление
// ---------------------------------------------------------------------------

/// Выпрямляет четырёхугольную область снимка в прямоугольник.
///
/// Матрица гомографии строится по соответствию четырёх пар точек, после чего
/// пиксели переносятся с бикубической интерполяцией: на тексте она заметно
/// чище билинейной, потому что не размывает штрихи букв.
pub fn perspective_correct(
    image: &DynamicImage,
    quad: Quad,
    target: Option<(u32, u32)>,
) -> AppResult<DynamicImage> {
    // Перекрученную рамку сначала пробуем расплести, а не отвергать.
    //
    // Углы приходят в том порядке, в каком их держит интерфейс, а человек
    // таскает их мышью свободно: перетащил левый верхний правее правого — и
    // стороны четырёхугольника пересеклись. Формально это «бабочка», и раньше
    // обработка честно отказывалась.
    //
    // Но отказ приходил в место, где его никто не видел: предпросмотр
    // проваливался, и в ленте оставалась **прежняя** картинка — исходный
    // снимок, ничем не выпрямленный. Со стороны выглядело так, будто на иных
    // трапециях обрезка «не растягивает углы, а слегка поворачивает», хотя на
    // деле она не выполнялась вовсе.
    //
    // `from_unordered` расставляет те же четыре точки по местам — левый
    // верхний действительно становится левым верхним, — и из «бабочки»
    // получается обычная трапеция. Порядок трогаем только когда он и правда
    // сломан: у нормальной рамки перестановка изменила бы ориентацию
    // результата.
    let quad = if quad.is_convex() {
        quad
    } else {
        let untangled = Quad::from_unordered(quad.corners());
        if !untangled.is_convex() {
            return Err(AppError::msg(
                "Углы заданы неверно: область должна быть выпуклым четырёхугольником",
            ));
        }
        untangled
    };

    let (width, height) = target.unwrap_or_else(|| quad.output_size());
    if width < 8 || height < 8 {
        return Err(AppError::msg("Выделенная область слишком мала"));
    }
    // Гигантский результат почти всегда означает ошибку в углах, а не желание
    // получить снимок на 400 мегапикселей.
    if width > 20_000 || height > 20_000 {
        return Err(AppError::msg("Выделенная область неправдоподобно велика"));
    }

    let from = [
        (quad.top_left.x, quad.top_left.y),
        (quad.top_right.x, quad.top_right.y),
        (quad.bottom_right.x, quad.bottom_right.y),
        (quad.bottom_left.x, quad.bottom_left.y),
    ];
    let (w, h) = (width as f32, height as f32);
    let to = [(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)];

    // Преобразование задаётся в прямом направлении «исходник → результат»:
    // warp_into обращает его самостоятельно, чтобы для каждого выходного
    // пикселя найти, откуда взять цвет.
    let projection = Projection::from_control_points(from, to)
        .ok_or_else(|| AppError::msg("Не удалось построить преобразование по заданным углам"))?;

    let source = image.to_rgb8();
    let mut canvas = RgbImage::new(width, height);
    // Края результата, оказавшиеся вне исходника, заливаем белым: чёрная кайма
    // на скане документа выглядит браком.
    imageproc::geometric_transformations::warp_into(
        &source,
        projection,
        Interpolation::Bicubic,
        Border::Constant(image::Rgb([255u8, 255, 255])),
        &mut canvas,
    );

    Ok(DynamicImage::ImageRgb8(canvas))
}

// ---------------------------------------------------------------------------
// Устранение наклона
// ---------------------------------------------------------------------------

/// Оценивает угол наклона строк в градусах.
///
/// Метод проекционного профиля — тот же, что в ScanTailor. Идея: если повернуть
/// страницу ровно, все буквы строки попадут в одни и те же горизонтальные ряды
/// пикселей. Профиль «сколько тёмного в каждой строке» станет гребёнкой с
/// высокими пиками на строках текста и нулями между ними, то есть его дисперсия
/// достигнет максимума. При наклоне буквы размазываются по соседним рядам, пики
/// сглаживаются, дисперсия падает.
///
/// Преобразование Хафа решало бы ту же задачу через прямые линии, но на обычном
/// тексте линий как таковых нет — есть россыпь букв, и Хаф на ней шумит.
///
/// Поиск двухэтапный: грубый проход с шагом в градус по всему диапазону, затем
/// точный вокруг найденного максимума. Полный перебор с мелким шагом стоил бы в
/// двадцать раз дороже при том же результате.
pub fn estimate_skew(image: &GrayImage, max_angle: f32) -> f32 {
    // Работаем на уменьшенной копии: наклон — свойство крупной структуры
    // страницы, и разрешение выше нескольких сотен пикселей ничего не добавляет,
    // зато замедляет перебор в разы.
    let scaled = downscale_gray(image, 800);
    let binary = quick_binarize(&scaled);

    let coarse = search_angle(&binary, -max_angle, max_angle, 1.0);
    let fine = search_angle(&binary, coarse - 1.0, coarse + 1.0, 0.1);
    // Ниже десятой доли градуса поворот незаметен, а лишняя интерполяция
    // только смазывает текст.
    if fine.abs() < 0.1 {
        return 0.0;
    }

    // Поворачиваем, только если найденный угол **заметно** лучше нуля.
    //
    // Перебор всегда возвращает какой-нибудь «лучший» угол — даже когда лист
    // уже ровный, а профиль отличается на доли процента. Раньше этого никто не
    // проверял, и на снимке тетради в клетку выравнивание доворачивало
    // выпрямленный лист на несколько градусов: клетка даёт сильный профиль в
    // обе стороны, а тень от руки и жёлтый корешок добавляют наклонных
    // структур, из-за которых максимум уезжает с нуля.
    //
    // Заметно это стало не сразу: пока предел был восемь градусов, кривизна
    // держалась в этих рамках и списывалась на съёмку. Стоило поднять предел
    // до пятнадцати ради листов, положенных на стекло криво, — и та же ошибка
    // стала вдвое размашистее.
    //
    // Десять процентов выигрыша — та граница, за которой строки действительно
    // выстраиваются в гребёнку. У честно наклонённого листа выигрыш
    // многократный, у ровного — единицы процентов.
    let at_zero = projection_variance(&binary, 0.0);
    let at_best = projection_variance(&binary, fine);
    if at_zero > 0.0 && at_best < at_zero * 1.10 {
        return 0.0;
    }
    fine
}

fn search_angle(binary: &GrayImage, from: f32, to: f32, step: f32) -> f32 {
    let mut best_angle = 0.0;
    let mut best_score = f64::MIN;

    let mut angle = from;
    while angle <= to {
        let score = projection_variance(binary, angle);
        if score > best_score {
            best_score = score;
            best_angle = angle;
        }
        angle += step;
    }
    best_angle
}

/// Дисперсия горизонтального проекционного профиля при заданном наклоне.
///
/// Само изображение не поворачиваем: для каждого тёмного пикселя достаточно
/// посчитать, в какой ряд он попадёт после поворота. Это на порядок дешевле
/// поворота с интерполяцией на каждом из сотни проверяемых углов.
///
/// ## Только ряды, целиком лежащие в кадре
///
/// Повёрнутый ряд у верхнего и нижнего края кадра выходит за его пределы и
/// собирает пикселей меньше, чем ряд посередине. Пока «тёмное» — это редкие
/// буквы на белой бумаге, разница ничтожна. Но у тёмного кадра — снимка
/// экрана в тёмной теме, фотографии в полумраке — тёмное почти всё: порог
/// Оцу относит к нему фон. Тогда при любом наклоне крайние ряды пустеют на
/// сотни пикселей, профиль становится «контрастнее», и перебор уверенно
/// выбирал угол там, где строк нет вовсе. Проверка выигрыша против нуля
/// этого не ловила: выигрыш был настоящим, только мерил он край кадра, а не
/// строки. Узкий снимок экрана с телефона так и доворачивался на несколько
/// градусов, с белыми уголками от заливки.
///
/// Поэтому вместе с профилем считается, сколько пикселей кадра вообще попало
/// в каждый ряд, и дисперсия берётся по рядам, покрытым не меньше чем на
/// [`FULL_ROW`] от самого полного. Посередине кадра таких рядов большинство
/// при любом угле из перебора, а неполные у краёв в счёт не идут.
fn projection_variance(binary: &GrayImage, angle_degrees: f32) -> f64 {
    let (width, height) = binary.dimensions();
    let radians = angle_degrees.to_radians();
    let (sin, cos) = radians.sin_cos();
    let center_x = width as f32 / 2.0;
    let center_y = height as f32 / 2.0;

    let mut profile = vec![0u32; height as usize];
    let mut cover = vec![0u32; height as usize];

    for y in 0..height {
        for x in 0..width {
            let dx = x as f32 - center_x;
            let dy = y as f32 - center_y;
            let rotated = center_y + (dx * sin + dy * cos);
            if rotated < 0.0 || rotated >= height as f32 {
                continue;
            }
            let row = rotated as usize;
            cover[row] += 1;
            // Интересует только тёмное.
            if binary.get_pixel(x, y).0[0] == 0 {
                profile[row] += 1;
            }
        }
    }

    let fullest = cover.iter().copied().max().unwrap_or(0);
    if fullest == 0 {
        return 0.0;
    }
    let threshold = (fullest as f32 * FULL_ROW) as u32;
    let rows: Vec<f64> = profile
        .iter()
        .zip(&cover)
        .filter(|(_, covered)| **covered >= threshold)
        .map(|(ink, _)| *ink as f64)
        .collect();

    // Дисперсия профиля. Чем контрастнее чередование «строка — просвет», тем
    // она выше.
    let n = rows.len() as f64;
    if n == 0.0 {
        return 0.0;
    }
    let mean = rows.iter().sum::<f64>() / n;
    rows.iter()
        .map(|v| {
            let d = v - mean;
            d * d
        })
        .sum::<f64>()
        / n
}

/// Какая доля самого полного ряда делает ряд «полным» для профиля наклона.
///
/// Ряд посередине кадра покрыт пикселями на всю ширину, а дискретизация
/// поворота даёт ему разброс в пиксель-другой; ряд, задетый краем кадра,
/// теряет десятки. Девять десятых разделяют их с запасом в обе стороны.
const FULL_ROW: f32 = 0.9;

/// Поворачивает изображение **по часовой стрелке** на заданный угол, заливая
/// открывшиеся углы белым.
///
/// Знак совпадает с тем, что возвращает [`estimate_skew`]: оценка отвечает на
/// вопрос «на сколько повернуть страницу, чтобы она стала ровной», и её
/// результат передаётся сюда напрямую. Ровно на этом месте была ошибка: угол
/// отрицался дважды, и выравнивание удваивало наклон вместо того, чтобы его
/// убирать.
pub fn rotate(image: &DynamicImage, angle_degrees: f32) -> DynamicImage {
    if angle_degrees.abs() < 0.01 {
        return image.clone();
    }
    let source = image.to_rgb8();
    let rotated = imageproc::geometric_transformations::rotate_about_center(
        &source,
        angle_degrees.to_radians(),
        Interpolation::Bicubic,
        Border::Constant(image::Rgb([255u8, 255, 255])),
    );
    DynamicImage::ImageRgb8(rotated)
}

/// Находит и убирает наклон за один вызов. Возвращает применённый угол.
pub fn deskew(image: &DynamicImage, max_angle: f32) -> (DynamicImage, f32) {
    let gray = image.to_luma8();
    let angle = estimate_skew(&gray, max_angle.clamp(0.5, 45.0));
    if angle.abs() < 0.05 {
        return (image.clone(), 0.0);
    }
    (rotate(image, angle), angle)
}

// ---------------------------------------------------------------------------
// Поворот на прямые углы
// ---------------------------------------------------------------------------

/// Поворот на 90, 180 или 270 градусов без интерполяции.
///
/// Кратные прямому углу повороты — это перестановка пикселей, а не
/// пересэмплирование: изображение не теряет ни одного бита резкости.
pub fn rotate_quarter(image: &DynamicImage, quarters: i32) -> DynamicImage {
    match quarters.rem_euclid(4) {
        1 => image.rotate90(),
        2 => image.rotate180(),
        3 => image.rotate270(),
        _ => image.clone(),
    }
}

// ---------------------------------------------------------------------------
// Общие помощники
// ---------------------------------------------------------------------------

/// Уменьшает изображение так, чтобы большая сторона не превышала предел.
pub fn downscale_gray(image: &GrayImage, max_side: u32) -> GrayImage {
    let (width, height) = image.dimensions();
    let longest = width.max(height);
    if longest <= max_side {
        return image.clone();
    }
    let factor = max_side as f32 / longest as f32;
    let target_w = ((width as f32 * factor).round() as u32).max(1);
    let target_h = ((height as f32 * factor).round() as u32).max(1);
    image::imageops::resize(
        image,
        target_w,
        target_h,
        image::imageops::FilterType::Triangle,
    )
}

/// Быстрая бинаризация по порогу Оцу — используется там, где важна не
/// красота, а скорость: при оценке наклона и поиске границ.
pub fn quick_binarize(image: &GrayImage) -> GrayImage {
    let level = imageproc::contrast::otsu_level(image);
    let mut out = GrayImage::new(image.width(), image.height());
    for (x, y, pixel) in image.enumerate_pixels() {
        out.put_pixel(
            x,
            y,
            Luma([if pixel.0[0] > level { 255 } else { 0 }]),
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Снимок обязан прийти повёрнутым так, как его задумала камера.
    ///
    /// Собираем JPEG с меткой «повернуть на четверть» вручную: телефона под
    /// рукой нет, а метка — это восемь байтов в заголовке. Кадр делаем
    /// заведомо неквадратным, иначе поворот не отличить от его отсутствия.
    ///
    /// Ловит ровно тот дефект, из-за которого вертикально снятый лист
    /// приезжал в обработку лежащим на боку: `image::open` метку не применяет,
    /// и заметно это становилось только после выпрямления перспективы.
    #[test]
    fn a_photo_arrives_rotated_the_way_the_camera_marked_it() {
        let dir = std::env::temp_dir().join("marinpdf-exif");
        std::fs::create_dir_all(&dir).expect("создать временную папку");
        let path = dir.join("боком.jpg");

        // Кадр 40×20 — «альбомный» в файле.
        let wide = DynamicImage::ImageRgb8(RgbImage::from_pixel(40, 20, image::Rgb([200, 200, 200])));
        let mut jpeg = Vec::new();
        wide.write_to(&mut std::io::Cursor::new(&mut jpeg), image::ImageFormat::Jpeg)
            .expect("закодировать JPEG");

        // APP1 с минимальным EXIF: одно поле `Orientation` = 6, то есть
        // «повернуть на четверть по часовой». Порядок байтов — от старшего
        // (`MM`), так его проще читать глазами в таблице ниже.
        let exif: Vec<u8> = {
            let mut body: Vec<u8> = b"Exif\0\0".to_vec();
            body.extend_from_slice(b"MM\0\x2a"); // TIFF-заголовок, big-endian
            body.extend_from_slice(&8u32.to_be_bytes()); // смещение первой папки
            body.extend_from_slice(&1u16.to_be_bytes()); // в папке одно поле
            body.extend_from_slice(&0x0112u16.to_be_bytes()); // тег Orientation
            body.extend_from_slice(&3u16.to_be_bytes()); // тип SHORT
            body.extend_from_slice(&1u32.to_be_bytes()); // одно значение
            body.extend_from_slice(&6u16.to_be_bytes()); // само значение
            body.extend_from_slice(&0u16.to_be_bytes()); // добивка до четырёх байт
            body.extend_from_slice(&0u32.to_be_bytes()); // следующей папки нет
            body
        };
        let mut with_exif = jpeg[..2].to_vec(); // SOI
        with_exif.extend_from_slice(&[0xFF, 0xE1]); // маркер APP1
        with_exif.extend_from_slice(&((exif.len() + 2) as u16).to_be_bytes());
        with_exif.extend_from_slice(&exif);
        with_exif.extend_from_slice(&jpeg[2..]);
        std::fs::write(&path, &with_exif).expect("записать снимок");

        let opened = open_photo(&path).expect("открыть снимок");
        assert_eq!(
            (opened.width(), opened.height()),
            (20, 40),
            "метка EXIF не применена: кадр остался лежать на боку"
        );

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn corner_ordering_is_canonical() {
        // Подаём углы в произвольном порядке.
        let quad = Quad::from_unordered([
            Point::new(100.0, 10.0),  // правый верхний
            Point::new(5.0, 90.0),    // левый нижний
            Point::new(10.0, 5.0),    // левый верхний
            Point::new(95.0, 100.0),  // правый нижний
        ]);
        assert_eq!(quad.top_left, Point::new(10.0, 5.0));
        assert_eq!(quad.top_right, Point::new(100.0, 10.0));
        assert_eq!(quad.bottom_right, Point::new(95.0, 100.0));
        assert_eq!(quad.bottom_left, Point::new(5.0, 90.0));
    }

    #[test]
    fn convexity_is_checked() {
        let good = Quad::full_frame(100, 100);
        assert!(good.is_convex());

        // «Бабочка»: стороны пересекаются.
        let crossed = Quad {
            top_left: Point::new(0.0, 0.0),
            top_right: Point::new(100.0, 100.0),
            bottom_right: Point::new(100.0, 0.0),
            bottom_left: Point::new(0.0, 100.0),
        };
        assert!(!crossed.is_convex());
    }

    #[test]
    fn output_size_follows_longest_edges() {
        let quad = Quad {
            top_left: Point::new(0.0, 0.0),
            top_right: Point::new(200.0, 0.0),
            bottom_right: Point::new(180.0, 300.0),
            bottom_left: Point::new(20.0, 300.0),
        };
        let (w, h) = quad.output_size();
        // Верхняя сторона длиннее нижней — берём её.
        assert_eq!(w, 200);
        // Боковые стороны наклонены, поэтому чуть длиннее вертикали в 300.
        assert_eq!(h, 301);
    }

    #[test]
    fn area_is_computed() {
        assert_eq!(Quad::full_frame(10, 20).area(), 200.0);
    }

    /// Рисует страницу с горизонтальными «строками текста».
    fn synthetic_page() -> DynamicImage {
        let mut page = RgbImage::from_pixel(400, 400, image::Rgb([255u8, 255, 255]));
        for row in (60..340).step_by(20) {
            for x in 60..340 {
                for dy in 0..3 {
                    page.put_pixel(x, row + dy, image::Rgb([20u8, 20, 20]));
                }
            }
        }
        DynamicImage::ImageRgb8(page)
    }

    #[test]
    fn skew_is_detected_on_slanted_lines() {
        // Ровную страницу наклоняем на известный угол и проверяем, что оценка
        // его находит. Знак здесь не проверяем — он вопрос соглашения и
        // проверяется отдельно, на полном цикле выравнивания.
        let straight = synthetic_page();
        let tilted = rotate(&straight, 3.0);

        let angle = estimate_skew(&tilted.to_luma8(), 10.0);
        assert!(
            (angle.abs() - 3.0).abs() < 1.0,
            "ожидали наклон около 3 градусов, получили {angle}"
        );
    }

    #[test]
    fn deskew_straightens_a_tilted_page() {
        // Главная проверка модуля: после выравнивания остаточный наклон должен
        // исчезнуть. Она ловит и ошибку в знаке поворота, которую проверка
        // одной лишь оценки угла пропустила бы.
        let straight = synthetic_page();
        let tilted = rotate(&straight, 4.0);
        assert!(
            estimate_skew(&tilted.to_luma8(), 15.0).abs() > 2.0,
            "подготовленный снимок обязан быть наклонён"
        );

        let (fixed, applied) = deskew(&tilted, 15.0);
        assert!(applied.abs() > 2.0, "выравнивание должно было сработать");

        let residual = estimate_skew(&fixed.to_luma8(), 15.0);
        assert!(
            residual.abs() < 1.0,
            "после выравнивания страница должна стать ровной, остаток {residual}"
        );
    }

    /// Ровный лист в клетку доворачивать нельзя.
    ///
    /// Тетрадная клетка даёт сильный профиль в обе стороны, поэтому перебор
    /// углов находит «лучший» и там, где выпрямлять нечего. Именно так
    /// выпрямленный гомографией снимок приезжал в ленту наклонённым на
    /// несколько градусов — и выглядело это как поломка обрезки.
    ///
    /// Проверка тем строже, что сетка слегка зашумлена: у настоящего снимка
    /// есть и тень, и корешок, и они добавляют наклонных структур.
    #[test]
    fn a_straight_grid_is_left_alone() {
        let mut page = RgbImage::from_pixel(400, 520, image::Rgb([250u8, 250, 248]));
        // Клетка: линии в обе стороны, как в тетради.
        for y in 0..page.height() {
            for x in 0..page.width() {
                if x % 16 == 0 || y % 16 == 0 {
                    page.put_pixel(x, y, image::Rgb([170u8, 180, 200]));
                }
            }
        }
        // Тень в углу — источник ложных наклонных границ.
        for y in 300..520 {
            for x in 240..400 {
                let pixel = page.get_pixel(x, y).0;
                page.put_pixel(
                    x,
                    y,
                    image::Rgb([
                        (pixel[0] as f32 * 0.72) as u8,
                        (pixel[1] as f32 * 0.72) as u8,
                        (pixel[2] as f32 * 0.72) as u8,
                    ]),
                );
            }
        }

        let image = DynamicImage::ImageRgb8(page);
        let (_, applied) = deskew(&image, 10.0);
        assert_eq!(
            applied, 0.0,
            "ровную клетку довернуло на {applied}° — выравнивание сработало там, где не должно"
        );
    }

    /// Узкий снимок экрана в тёмной теме: тёмный фон, светлые надписи.
    ///
    /// Порог Оцу относит к «тёмному» весь фон, и прежний профиль считал
    /// пустеющие при повороте крайние ряды выигрышем — снимок доворачивало
    /// на несколько градусов, с белыми уголками заливки.
    fn dark_screenshot(tilt_degrees: f32) -> DynamicImage {
        let (width, height) = (360u32, 800u32);
        let mut page = RgbImage::from_pixel(width, height, image::Rgb([28u8, 40, 46]));
        let slope = tilt_degrees.to_radians().tan();
        // Надписи — строки разной длины, как пункты меню. Буквы — штрихами в
        // два пикселя через пять, с пробелами между словами: у настоящего
        // текста светлого в строке меньше половины, и сплошная полоса дала бы
        // профилю силу, которой у снимка экрана нет.
        for (n, row) in (40..height - 40).step_by(36).enumerate() {
            let length = 120 + (n as u32 * 37) % 160;
            for x in 70..(70 + length).min(width - 20) {
                if (x % 5) >= 2 || (x / 40) % 4 == 3 {
                    continue;
                }
                let shift = ((x as f32 - width as f32 / 2.0) * slope).round() as i32;
                for dy in 0..9 {
                    let y = row as i32 + dy + shift;
                    if y >= 0 && (y as u32) < height {
                        page.put_pixel(x, y as u32, image::Rgb([235u8, 240, 240]));
                    }
                }
            }
        }
        DynamicImage::ImageRgb8(page)
    }

    #[test]
    fn a_dark_narrow_screenshot_is_left_alone() {
        let (_, applied) = deskew(&dark_screenshot(0.0), 10.0);
        assert_eq!(applied, 0.0, "ровный тёмный снимок экрана довернуло на {applied}°");
    }

    /// Обратная сторона: по-настоящему наклонённые светлые строки на тёмном
    /// фоне оценка по-прежнему находит — полные ряды строки и содержат.
    #[test]
    fn light_lines_on_a_dark_page_still_show_their_skew() {
        let angle = estimate_skew(&dark_screenshot(3.0).to_luma8(), 10.0);
        assert!((angle.abs() - 3.0).abs() < 1.0, "ожидали наклон около 3°, получили {angle}");
    }

    /// Сильно скошенная трапеция должна растянуться **по углам**.
    ///
    /// Ставим метки в четыре угла области и убеждаемся, что после
    /// преобразования они оказались в четырёх углах результата. Если бы вместо
    /// гомографии выполнялся поворот или вырезание по описанной рамке, метки
    /// разъехались бы к середине сторон или вовсе за кадр.
    ///
    /// Трапеция намеренно резкая: верхняя сторона вдвое короче нижней — так
    /// снимают лист, держа телефон под углом к столу.
    #[test]
    fn a_steep_trapezium_is_stretched_by_its_corners() {
        let mut canvas = RgbImage::from_pixel(400, 400, image::Rgb([180u8, 180, 180]));
        let quad = Quad {
            top_left: Point::new(150.0, 40.0),
            top_right: Point::new(250.0, 40.0),
            bottom_right: Point::new(370.0, 360.0),
            bottom_left: Point::new(30.0, 360.0),
        };
        // Метка в каждом углу области.
        for corner in quad.corners() {
            for dy in -4i32..=4 {
                for dx in -4i32..=4 {
                    let x = (corner.x as i32 + dx).clamp(0, 399) as u32;
                    let y = (corner.y as i32 + dy).clamp(0, 399) as u32;
                    canvas.put_pixel(x, y, image::Rgb([20u8, 20, 20]));
                }
            }
        }

        let result = perspective_correct(&DynamicImage::ImageRgb8(canvas), quad, Some((200, 260)))
            .expect("выпрямление должно пройти");
        let gray = result.to_luma8();

        // В каждом углу результата обязана оказаться метка. Ищем в окрестности,
        // а не в одной точке: стороны растягиваются с разным коэффициентом, и
        // метка в результате получается разного размера.
        let darkest = |x0: u32, y0: u32| {
            let mut best = 255u8;
            for y in y0..(y0 + 12).min(gray.height()) {
                for x in x0..(x0 + 12).min(gray.width()) {
                    best = best.min(gray.get_pixel(x, y).0[0]);
                }
            }
            best
        };
        for (x, y, имя) in [
            (0u32, 0u32, "левый верхний"),
            (188, 0, "правый верхний"),
            (188, 248, "правый нижний"),
            (0, 248, "левый нижний"),
        ] {
            let value = darkest(x, y);
            assert!(
                value < 120,
                "в углу «{имя}» нет метки (самый тёмный пиксель {value}):                  область не растянута по углам"
            );
        }
    }

    /// Перекрученную рамку расплетаем, а не отвергаем.
    ///
    /// Человек таскает углы мышью и легко заводит левый верхний правее
    /// правого. Раньше обработка отказывалась, отказ приходил в предпросмотр —
    /// и в ленте оставалась прежняя, ничем не выпрямленная картинка. Выглядело
    /// это как «на некоторых трапециях обрезка только поворачивает».
    #[test]
    fn a_tangled_quad_is_untangled_instead_of_refused() {
        let canvas = DynamicImage::ImageRgb8(RgbImage::from_pixel(
            300,
            300,
            image::Rgb([200u8, 200, 200]),
        ));
        // «Бабочка»: верхние углы поменяны местами, стороны пересекаются.
        let tangled = Quad {
            top_left: Point::new(240.0, 40.0),
            top_right: Point::new(60.0, 40.0),
            bottom_right: Point::new(250.0, 260.0),
            bottom_left: Point::new(50.0, 260.0),
        };
        assert!(!tangled.is_convex(), "рамка для проверки обязана быть перекрученной");

        let result = perspective_correct(&canvas, tangled, None);
        assert!(
            result.is_ok(),
            "перекрученную рамку следует расплести: {:?}",
            result.err()
        );
    }

    #[test]
    fn perspective_correction_produces_requested_size() {
        let source = DynamicImage::ImageRgb8(RgbImage::from_pixel(
            200,
            200,
            image::Rgb([120u8, 130, 140]),
        ));
        let quad = Quad {
            top_left: Point::new(20.0, 10.0),
            top_right: Point::new(180.0, 30.0),
            bottom_right: Point::new(170.0, 190.0),
            bottom_left: Point::new(10.0, 170.0),
        };
        let result = perspective_correct(&source, quad, Some((300, 400))).unwrap();
        assert_eq!(result.width(), 300);
        assert_eq!(result.height(), 400);
    }

    #[test]
    fn non_convex_quad_is_rejected() {
        let source = DynamicImage::ImageRgb8(RgbImage::new(50, 50));

        // «Бабочка» из четырёх углов прямоугольника — случай поправимый: те же
        // точки складываются в нормальную рамку, стоит расставить их по
        // местам. Именно так человек и промахивается, таская углы мышью.
        let crossed = Quad {
            top_left: Point::new(0.0, 0.0),
            top_right: Point::new(50.0, 50.0),
            bottom_right: Point::new(50.0, 0.0),
            bottom_left: Point::new(0.0, 50.0),
        };
        assert!(
            perspective_correct(&source, crossed, None).is_ok(),
            "перепутанный порядок углов — не повод отказывать"
        );

        // А вот выродившееся в линию не спасёт никакая перестановка.
        let flat = Quad {
            top_left: Point::new(0.0, 25.0),
            top_right: Point::new(50.0, 25.0),
            bottom_right: Point::new(50.0, 25.0),
            bottom_left: Point::new(0.0, 25.0),
        };
        assert!(
            perspective_correct(&source, flat, None).is_err(),
            "вырожденную область принимать нельзя"
        );
    }
}
