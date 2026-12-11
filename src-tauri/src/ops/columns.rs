//! Разрыв строк по колонкам.
//!
//! ## Зачем
//!
//! Две колонки на странице читаются как одна строка: слова обеих колонок
//! стоят на одной базовой линии, и сборщик строк (`ops::info::group_lines`,
//! `ops::layout::group_lines`) склеивает их в одну. Дальше переводчик
//! получает абзац из двух колонок, а выделение — строку через всю страницу.
//!
//! ## Как ищутся колонки
//!
//! Колонки — это геометрия, и гадать о них по «широкому пробелу» ненадёжно:
//! широкий пробел бывает и внутри колонки, и в выключенной по формату строке,
//! и в ячейке таблицы. Поэтому сначала ищется **коридор** — вертикальная
//! полоса, в которой на странице нет текста, — и только потом проверяется,
//! что это именно граница между колонками.
//!
//! 1. В строке ищутся **промежутки** между соседними словами. Промежуток
//!    шире высоты буквы ([`COLUMN_GAP`]) — кандидат на межколонник.
//! 2. Кандидаты собираются в группы по **правому краю** промежутка: у
//!    колонок начало текста справа постоянно (это левое поле колонки), а
//!    левый край гуляет вместе с последним словом строки.
//! 3. Ядро группы — пересечение её промежутков: коридор между колонками.
//!    Узкий коридор — не колонка ([`MIN_GUTTER`]).
//!
//! ## Полосы страницы
//!
//! Страница — не ровное поле текста: заголовок на всю ширину, таблица или
//! врезка посреди листа, колонтитул. Такие строки идут **через** колонки и
//! относятся ни к одной из них. Поэтому страница режется на горизонтальные
//! **полосы** — участки, внутри которых текст идёт сплошным потоком, — и в
//! каждой полосе колонки ищутся отдельно.
//!
//! * Строка, которая перекрывает коридор, — строка во всю ширину: заголовок,
//!   таблица, врезка. Она не часть колонки.
//! * Несколько таких строк подряд отделяют полосу от остальных: так таблица
//!   посреди листа не отменяет колонки выше и ниже неё.
//! * Порог «строка перекрывает коридор» считается **внутри полосы**: дыра
//!   внутри колонки (широкий пробел, совпавший у нескольких строк) задевает
//!   почти все строки, и такой коридор отбрасывается.
//!
//! ## Откуда правила
//!
//! * **Poppler** (`TextOutputDev.cc`): колонки восстанавливаются при разборе
//!   страницы, а не угадываются по пробелам; заголовок на всю ширину над
//!   двумя колонками не считается частью колонок.
//! * **MuPDF** (`stext-device.c`): движок режет строку там, где перо сделало
//!   длинный прыжок по базовой линии, — то есть ровно на границе колонок.
//! * **pdfcraft** (PR #2431, issue #2387): правило «коридор, повторяющийся на
//!   трёх соседних базовых линиях», с проверкой, что коридор ничем не
//!   пересечён. Оттуда взята и сама идея опоры на несколько строк.
//! * **XY-Cut** (разрез по самому широкому пустому коридору): оттуда взята
//!   идея искать пустую вертикальную полосу и резать страницу по горизонтали.
//!
//! Страница, где колонок не нашлось, разбирается как раньше — одной
//! колонкой.

use crate::pdfdoc::Rect;

/// Ширина промежутка-кандидата — в долях высоты буквы. Обычный пробел
/// (четверть-треть кегля) сюда не попадает, а межколонник попадает.
pub const COLUMN_GAP: f32 = 0.8;

/// Минимальная ширина коридора — в долях высоты буквы. Узкий коридор
/// колонкой не считается: это промежуток между словами.
pub const MIN_GUTTER: f32 = 1.0;

/// Строк, подтверждающих полосу. Одна широкая дыра — ещё не колонка.
pub const MIN_SUPPORT: usize = 3;

/// Какая доля строк полосы должна подтверждать коридор. Коридор, который
/// нашёлся в десяти строках из сорока, — случайность, а не граница колонок.
pub const MIN_SUPPORT_SHARE: f32 = 0.25;

/// Слов с каждой стороны от полосы.
pub const MIN_SIDE_ROWS: usize = 3;

/// Какая доля текста должна лежать по каждую сторону межколонника.
///
/// Ячейка таблицы, растянутой на обе колонки, даёт такую же полосу, но по
/// одну сторону от неё — тонкая колонка цифр, а не половина текста.
pub const MIN_COLUMN_SHARE: f32 = 0.15;

/// Какая доля ширины колонки должна быть занята текстом.
///
/// У колонки **текста** строки выключены по формату и доходят до правого
/// края колонки: заполнение 75–95 %. У таблицы ячейки короткие, и справа от
/// них пусто: заполнение ниже половины. По этому признаку таблица на всю
/// ширину отличается от двух колонок текста — иначе страница с таблицей
/// разъезжалась бы на колонки построчно.
///
/// Порог 0,75 подобран на реальных файлах: у текстовых колонок ESC и KDIGO
/// заполнение 0,89–1,0, у табличных страниц — 0,59–0,69.
pub const MIN_COLUMN_FILL: f32 = 0.75;

/// Две точки считаются одной и той же, если разошлись меньше чем на это.
const EPS: f32 = 0.5;

/// Насколько могут разойтись правые края промежутков, чтобы считаться
/// одной и той же полосой. Поле колонки — одна точка, но в разных строках
/// оно может отличаться на доли пункта.
const EDGE_TOLERANCE: f32 = 2.0;

/// Сколько раз полоса может быть разрезана на части за один проход.
const ROUNDS: usize = 4;

/// Доля строк полосы, которые должны делиться по контекстному межколоннику.
///
/// Коридор, подтверждённый в другой полосе страницы, принимается, если его
/// подтверждает не меньше половины строк, у которых есть текст по обе
/// стороны.
const CONTEXT_SHARE: f32 = 0.5;

/// Заполнение колонок для контекстного межколонника.
///
/// У обычного межколонника колонки заполнены до края (см.
/// MIN_COLUMN_FILL). У контекстного левая колонка может быть короче —
/// например, список сокращений, — поэтому порог ниже.
const CONTEXT_MIN_FILL: f32 = 0.5;

/// Слов на стороне строки, чтобы строка читалась как проза, а не как ячейка.
const CONTEXT_MIN_WORDS: usize = 3;

/// Насколько левый текст может зайти в коридор, чтобы строка ещё делилась.
///
/// Ячейка таблицы доходит до самого коридора: такую строку делить нельзя.
const CONTEXT_LEFT_REACH: f32 = 2.0;

/// Сколько строк вокруг опорных считаются «рядом» с коридором.
///
/// Четыре строки — как в pdfcraft: соседние строки вокруг пустого коридора
/// и есть его опора; далёкие строки ничего не говорят.
const WINDOW_ROWS: usize = 4;

/// Элемент строки: рамка и кегль.
#[derive(Debug, Clone, Copy)]
pub struct Item {
    pub rect: Rect,
    pub size: f32,
}

impl Item {
    pub fn new(rect: Rect, size: f32) -> Self {
        Item { rect, size }
    }
}

/// Полоса межколонника: вертикальный коридор, в котором текста нет.
#[derive(Debug, Clone, Copy)]
pub struct Gutter {
    /// Левый край коридора: конец текста слева.
    pub x0: f32,
    /// Правый край коридора: начало текста справа.
    pub x1: f32,
    /// Середина коридора — по ней строки относятся к колонкам.
    pub center: f32,
    /// Строки, разорванные этой полосой.
    pub merged: usize,
    /// Строки целиком слева от полосы.
    pub left: usize,
    /// Строки целиком справа от полосы.
    pub right: usize,
    /// Заполнение левой колонки текстом: доля ширины колонки, занятая
    /// строками. У колонки текста — около 0,9, у таблицы — меньше половины.
    pub fill_left: f32,
    /// Заполнение правой колонки текстом.
    pub fill_right: f32,
}

impl Gutter {
    /// Слово стоит в коридоре?
    pub fn covers(&self, from: f32, to: f32) -> bool {
        from <= self.x1 && to >= self.x0
    }
}

/// Горизонтальная полоса страницы: участок, где текст идёт сплошным
/// потоком, без заголовков и таблиц во всю ширину.
#[derive(Debug, Clone)]
pub struct Band {
    /// Строки полосы — номера строк страницы, сверху вниз.
    pub rows: Vec<usize>,
    /// Полосы межколонников этой полосы, слева направо.
    pub gutters: Vec<Gutter>,
    /// Верх полосы в системе строки: чем выше, тем раньше полоса идёт.
    pub top: f32,
    /// Низ полосы в системе строки.
    pub bottom: f32,
}

/// Разбивка страницы на колонки.
#[derive(Debug, Clone)]
pub struct Split {
    /// Полосы страницы, сверху вниз.
    pub bands: Vec<Band>,
    /// Индексы элементов каждой строки, перед которыми строка рвётся.
    /// Пусто — строка не рвётся.
    pub breaks: Vec<Vec<usize>>,
    /// Число колонок: 1 — страница одноколоночная.
    pub count: usize,
}

impl Split {
    /// Номер полосы, в которой живёт строка `row`.
    pub fn band_of(&self, row: usize) -> usize {
        // Полосы идут сверху вниз, и строки внутри полосы — тоже. Поэтому полоса
        // ищется делением пополам по началу полосы, а не перебором всех строк
        // всех полос: на странице с сотнями строк это квадратичная работа.
        let at = self.bands.partition_point(|band| {
            band.rows.first().is_some_and(|first| *first <= row)
        });
        if at == 0 {
            return 0;
        }
        let band = &self.bands[at - 1];
        if band.rows.contains(&row) {
            at - 1
        } else {
            0
        }
    }

    /// Номер колонки строки, начавшейся в `x`, внутри её полосы.
    pub fn column_at(&self, band: usize, x: f32) -> usize {
        self.bands
            .get(band)
            .map(|band| band.gutters.iter().filter(|g| g.center <= x).count())
            .unwrap_or(0)
    }

    /// Полоса, в которой стоит точка `y` — в системе строки.
    ///
    /// Точка вне полос (заголовок над текстом, подпись под колонками) берёт
    /// ближайшую полосу: иначе такой абзац встал бы в начало страницы и
    /// перепутал порядок чтения.
    pub fn band_at_y(&self, y: f32) -> usize {
        let mut best = 0;
        let mut best_gap = f32::MAX;
        for (index, band) in self.bands.iter().enumerate() {
            let gap = if y > band.top {
                y - band.top
            } else if y < band.bottom {
                band.bottom - y
            } else {
                0.0
            };
            if gap < best_gap {
                best_gap = gap;
                best = index;
            }
        }
        best
    }

    /// Число колонок в полосе.
    pub fn columns_of(&self, band: usize) -> usize {
        self.bands
            .get(band)
            .map(|band| band.gutters.len() + 1)
            .unwrap_or(1)
    }

    /// Полосы межколонников полосы страницы.
    pub fn gutters_of(&self, band: usize) -> &[Gutter] {
        self.bands
            .get(band)
            .map(|band| band.gutters.as_slice())
            .unwrap_or(&[])
    }
}

/// Кандидат на межколонник: коридор и его положение.
#[derive(Debug, Clone)]
struct Candidate {
    /// Коридор: левый и правый край.
    core: (f32, f32),
    /// Границы коридора для отчёта.
    gutter: Gutter,
    /// Строки, где промежуток стоит ровно на этом месте.
    ///
    /// Это опора коридора: межколонник подтверждают строки, у которых промежуток
    /// стоит **там же**, а не любые строки, промежуток которых накрывает
    /// коридор. Иначе широкий пробел, гуляющий по строке, набирал бы опору
    /// на каждой строке подряд.
    rows: Vec<usize>,
}

/// Находит колонки страницы и места разрыва строк.
///
/// `rows` — строки страницы слева направо, каждая строка — список элементов
/// (слов) в порядке чтения.
pub fn plan(rows: &[Vec<Item>]) -> Split {
    plan_with_tables(rows, &[])
}

/// То же, но с учётом таблиц: `tables[row][item]` — номер таблицы, которой
/// принадлежит слово (`0` — обычный текст).
///
/// Промежуток **внутри одной таблицы** межколонником не считается: узкие
/// столбцы таблицы не должны превращаться в текстовые колонки. Промежуток
/// между таблицей и обычным текстом (или между двумя разными таблицами)
/// остаётся кандидатом — таблица в колонке и текст в соседней колонке
/// разделяются как обычно.
pub fn plan_with_tables(rows: &[Vec<Item>], tables: &[Vec<u32>]) -> Split {
    let candidates = candidates(rows, tables);
    let mut bands: Vec<Band> = vec![Band {
        rows: (0..rows.len()).collect(),
        gutters: Vec::new(),
        top: 0.0,
        bottom: 0.0,
    }];

    // Полосы уточняются по кругу: разрезали полосу по строкам во всю ширину —
    // в частях колонки ищутся заново.
    for _ in 0..ROUNDS {
        let mut next: Vec<Band> = Vec::new();
        let mut changed = false;
        for band in &bands {
            let (_, spanning) = band_columns(rows, band, &candidates);
            let parts = split_band(&band.rows, &spanning);
            if parts.len() > 1 {
                changed = true;
            }
            for part in parts {
                next.push(Band {
                    rows: part,
                    gutters: Vec::new(),
                    top: 0.0,
                    bottom: 0.0,
                });
            }
        }
        bands = next;
        if !changed {
            break;
        }
    }

    // Границы полос по вертикали: по ним абзац относится к полосе, а полосы
    // идут сверху вниз.
    for band in &mut bands {
        let (top, bottom) = band_bounds(rows, &band.rows);
        band.top = top;
        band.bottom = bottom;
    }

    // Финальный проход: колонки в каждой полосе и разрывы строк.
    let mut breaks = vec![Vec::new(); rows.len()];
    for band in &mut bands {
        let (gutters, _) = band_columns(rows, band, &candidates);
        band.gutters = gutters;
    }

    // Контекстный проход: полоса, где коридор не подтвердился, перенимает его
    // у соседних полос страницы. Так полоса со списком сокращений и номерами
    // страниц (коридор перекрыт) делится так же, как полоса над ней.
    let confirmed = page_cores(&bands);
    for band in &mut bands {
        let extra = context_gutters(rows, band, &confirmed);
        if extra.is_empty() {
            continue;
        }
        band.gutters.extend(extra);
        band.gutters
            .sort_by(|a, b| a.x0.partial_cmp(&b.x0).unwrap_or(std::cmp::Ordering::Equal));
    }
    for band in &bands {
        let band_rows = band.rows.clone();
        for row in band_rows {
            let mut found: Vec<usize> = band
                .gutters
                .iter()
                .filter_map(|gutter| break_at(&rows[row], gutter))
                .collect();
            found.sort_unstable();
            found.dedup();
            breaks[row] = found;
        }
    }

    let count = bands
        .iter()
        .map(|band| band.gutters.len() + 1)
        .max()
        .unwrap_or(1);
    Split {
        bands,
        breaks,
        count,
    }
}

/// Кандидаты на межколонник: коридоры, найденные по промежуткам строк.
fn candidates(rows: &[Vec<Item>], tables: &[Vec<u32>]) -> Vec<Candidate> {
    let mut found: Vec<Candidate> = Vec::new();
    for cluster in cluster_gaps(rows, tables) {
        let core = cluster.core();
        let width = core.1 - core.0;
        // Мера — высота букв у самого коридора, а не по странице: см.
        // `Cluster::height`.
        if width < MIN_GUTTER * cluster.height() {
            continue;
        }
        found.push(Candidate {
            core,
            gutter: Gutter {
                x0: core.0,
                x1: core.1,
                center: (core.0 + core.1) / 2.0,
                merged: 0,
                left: 0,
                right: 0,
                fill_left: 0.0,
                fill_right: 0.0,
            },
            rows: cluster.rows(),
        });
    }
    // Коридоры, ядра которых пересекаются, — одна и та же полоса, найденная
    // дважды: например, когда левое поле колонки гуляет на пару пунктов.
    let mut merged: Vec<Candidate> = Vec::new();
    for candidate in found {
        match merged.iter_mut().find(|other| {
            other.core.0 <= candidate.core.1 + EPS && other.core.1 >= candidate.core.0 - EPS
        }) {
            Some(other) => {
                if candidate.rows.len() > other.rows.len() {
                    *other = candidate;
                }
            }
            None => merged.push(candidate),
        }
    }
    merged.sort_by(|a, b| {
        a.core
            .0
            .partial_cmp(&b.core.0)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    merged
}

/// Верх и низ полосы по её строкам — в системе строки.
///
/// Система строки: текст идёт вдоль +X, верх букв смотрит в +Y. Поэтому
/// верх полосы — наибольшая отметка, низ — наименьшая.
fn band_bounds(rows: &[Vec<Item>], band_rows: &[usize]) -> (f32, f32) {
    let mut top = f32::MIN;
    let mut bottom = f32::MAX;
    for &row in band_rows {
        for item in &rows[row] {
            top = top.max(item.rect.y1);
            bottom = bottom.min(item.rect.y0);
        }
    }
    if top >= bottom {
        (0.0, 0.0)
    } else {
        (top, bottom)
    }
}

/// Колонки полосы и строки, которые идут во всю ширину.
///
/// Коридор подходит, если его подтверждают несколько строк полосы и
/// пересекают его немногие: иначе это дыра внутри колонки.
fn band_columns(
    rows: &[Vec<Item>],
    band: &Band,
    candidates: &[Candidate],
) -> (Vec<Gutter>, Vec<usize>) {
    let mut chosen: Vec<(usize, Vec<usize>, Vec<usize>, (f32, f32))> = Vec::new();
    for (index, candidate) in candidates.iter().enumerate() {
        // Опора: строки, где промежуток стоит ровно на этом месте.
        let support: Vec<usize> = candidate
            .rows
            .iter()
            .copied()
            .filter(|row| band.rows.contains(row))
            .collect();
        if support.len() < MIN_SUPPORT {
            continue;
        }
        // Коридор, подтверждённый парой строк из полусотни, — случайность.
        // Доля считается по соседним строкам, а не по всей полосе: крупная
        // шапка вверху не должна отменять колонки под ней.
        let window = window_rows(band, &support);
        if (support.len() as f32) < MIN_SUPPORT_SHARE * window.len() as f32 {
            continue;
        }
        // Опора с обеих сторон: у колонки есть текст и слева от коридора, и
        // справа. Правило из pdfcraft (PR #7745): пустой коридор держит
        // колонку, только если строки по обе стороны есть.
        let (before, after) = sides_of(&rows, &support, candidate.core);
        if before < MIN_SIDE_ROWS || after < MIN_SIDE_ROWS {
            continue;
        }
        // Слова по обе стороны от коридора и сопоставимая доля текста.
        if !sides_ok(rows, band, candidate.core) {
            continue;
        }
        // Колонка текста заполнена до края, а в таблице справа от ячеек
        // пусто. Без этой проверки таблица на всю ширину разъезжалась бы на
        // колонки и читалась бы построчно.
        let Some(fills) = filled_ok(rows, &support, candidate.core) else {
            continue;
        };
        // Строки, идущие через коридор, считаем **рядом с ним**: далёкий
        // заголовок к колонке под ним отношения не имеет. В окне коридора
        // таких строк должно быть меньше, чем опорных с любой стороны:
        // одиночный заголовок на всю ширину колонки не отменяет, а широкая
        // дыра внутри колонки — отменяет. Правило относительное, а не «доля
        // от длины полосы»: длина полосы тут ни при чём, а заголовок всегда
        // один. Правило из pdfcraft (issue #2387).
        let crossing = crossing_near(&rows, &window, candidate.core);
        if crossing >= before.min(after) {
            continue;
        }
        // Все строки полосы, идущие через коридор: по ним полоса режется на
        // части (заголовок, таблица).
        let spanning: Vec<usize> = band
            .rows
            .iter()
            .copied()
            .filter(|row| row_straddles(&rows[*row], candidate.core))
            .collect();
        chosen.push((index, support, spanning, fills));
    }

    let mut gutters: Vec<Gutter> = Vec::new();
    for (index, support, _, fills) in &chosen {
        let candidate = &candidates[*index];
        let mut gutter = candidate.gutter;
        gutter.merged = support.len();
        gutter.fill_left = fills.0;
        gutter.fill_right = fills.1;
        let (mut left, mut right) = (0, 0);
        for row in &band.rows {
            let has_left = rows[*row]
                .iter()
                .any(|item| item.rect.x1 <= candidate.core.0 + EPS);
            let has_right = rows[*row]
                .iter()
                .any(|item| item.rect.x0 >= candidate.core.1 - EPS);
            match (has_left, has_right) {
                (true, false) => left += 1,
                (false, true) => right += 1,
                _ => {}
            }
        }
        gutter.left = left;
        gutter.right = right;
        gutters.push(gutter);
    }
    gutters.sort_by(|a, b| a.x0.partial_cmp(&b.x0).unwrap_or(std::cmp::Ordering::Equal));

    // Строки, которые идут во всю ширину: их пересекает хотя бы одна колонка.
    let mut spanning: Vec<usize> = Vec::new();
    for (_, _, rows_of, _) in &chosen {
        spanning.extend(rows_of.iter().copied());
    }
    spanning.sort_unstable();
    spanning.dedup();
    (gutters, spanning)
}

/// Межколонники, подтверждённые хотя бы в одной полосе страницы.
///
/// Коридор, найденный в одной полосе, виден и в соседних: полоса, где
/// коридор перекрыт (номера страниц в списке, широкая врезка), берёт его у
/// соседей — иначе строки такой полосы остаются слитыми.
fn page_cores(bands: &[Band]) -> Vec<(f32, f32)> {
    let mut cores: Vec<(f32, f32)> = Vec::new();
    for band in bands {
        for gutter in &band.gutters {
            let known = cores
                .iter()
                .any(|(a, b)| *a <= gutter.x1 + EPS && *b >= gutter.x0 - EPS);
            if !known {
                cores.push((gutter.x0, gutter.x1));
            }
        }
    }
    cores.sort_by(|a, b| a.0.total_cmp(&b.0));
    cores
}

/// Контекстные межколонники полосы: коридор, подтверждённый в другой полосе
/// страницы, но в этой не подтвердившийся.
///
/// Коридор считается принятым, если полоса сама показывает границу колонки:
/// строки делятся по нему (правый край левой части не заходит в коридор),
/// таких строк не меньше половины строк с текстом по обе стороны, а текст с
/// обеих сторон — проза, а не ячейки таблицы.
fn context_gutters(rows: &[Vec<Item>], band: &Band, confirmed: &[(f32, f32)]) -> Vec<Gutter> {
    let mut found: Vec<Gutter> = Vec::new();
    for core in confirmed {
        if band
            .gutters
            .iter()
            .any(|gutter| gutter.x0 <= core.1 + EPS && gutter.x1 >= core.0 - EPS)
        {
            continue;
        }
        let probe = Gutter {
            x0: core.0,
            x1: core.1,
            center: (core.0 + core.1) / 2.0,
            merged: 0,
            left: 0,
            right: 0,
            fill_left: 0.0,
            fill_right: 0.0,
        };
        let mut support: Vec<usize> = Vec::new();
        let mut both = 0usize;
        let mut only_left = 0usize;
        let mut only_right = 0usize;
        let mut left_edges: Vec<f32> = Vec::new();
        let mut left_words: Vec<usize> = Vec::new();
        let mut right_words: Vec<usize> = Vec::new();
        for &row in &band.rows {
            let items = &rows[row];
            let has_left = items.iter().any(|item| item.rect.x1 <= core.0 + EPS);
            let has_right = items.iter().any(|item| item.rect.x0 >= core.1 - EPS);
            match (has_left, has_right) {
                (true, true) => both += 1,
                (true, false) => only_left += 1,
                (false, true) => only_right += 1,
                (false, false) => {}
            }
            let Some(at) = break_at(items, &probe) else {
                continue;
            };
            let left = &items[..at];
            // Левый текст не должен заходить в коридор: иначе это не колонки,
            // а ячейки таблицы, и делить такую строку нельзя.
            let left_max = left
                .iter()
                .map(|item| item.rect.x1)
                .fold(f32::MIN, f32::max);
            if left_max > core.0 + CONTEXT_LEFT_REACH {
                continue;
            }
            let left_min = left
                .iter()
                .map(|item| item.rect.x0)
                .fold(f32::MAX, f32::min);
            support.push(row);
            left_edges.push(left_min);
            left_words.push(left.len());
            right_words.push(items.len() - at);
        }
        if support.len() < MIN_SUPPORT {
            continue;
        }
        if (support.len() as f32) < CONTEXT_SHARE * both as f32 {
            continue;
        }
        // Текст с обеих сторон — проза, а не ячейки: в таблице слова короткие.
        if median_count(&left_words) < CONTEXT_MIN_WORDS
            && median_count(&right_words) < CONTEXT_MIN_WORDS
        {
            continue;
        }
        // Левый край колонки в таких строках один и тот же.
        if !aligned_edges(&left_edges) {
            continue;
        }
        let Some((fill_left, fill_right)) = column_fills(rows, &support, *core) else {
            continue;
        };
        if fill_left < CONTEXT_MIN_FILL || fill_right < CONTEXT_MIN_FILL {
            continue;
        }
        let mut gutter = probe;
        gutter.merged = support.len();
        gutter.left = only_left;
        gutter.right = only_right;
        gutter.fill_left = fill_left;
        gutter.fill_right = fill_right;
        found.push(gutter);
    }
    found
}

/// Совпадают ли левые края текста: колонка начинается на одном месте.
fn aligned_edges(edges: &[f32]) -> bool {
    let mut best = 0usize;
    for edge in edges {
        let count = edges
            .iter()
            .filter(|other| (**other - *edge).abs() <= EDGE_TOLERANCE)
            .count();
        best = best.max(count);
    }
    best >= MIN_SUPPORT
}

/// Медиана числа слов; для пустого списка — ноль.
fn median_count(values: &[usize]) -> usize {
    if values.is_empty() {
        return 0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    sorted[sorted.len() / 2]
}

/// Строки рядом с опорными: окно в несколько строк вокруг них.
///
/// Это и соседи коридора, и масштаб, в котором коридор считается
/// подтверждённым: строки за пределами окна к колонке под ними отношения
/// не имеют.
fn window_rows(band: &Band, support: &[usize]) -> Vec<usize> {
    band.rows
        .iter()
        .copied()
        .filter(|row| {
            support.iter().any(|anchor| {
                (*anchor as i64 - *row as i64).unsigned_abs() as usize <= WINDOW_ROWS
            })
        })
        .collect()
}

/// Сколько строк рядом с коридором идут через него текстом.
///
/// Окно — строки, соседние с опорными: заголовок через двадцать строк выше
/// к колонке под ним отношения не имеет, а строка, пересекающая коридор
/// вплотную, — имеет.
fn crossing_near(
    rows: &[Vec<Item>],
    window: &[usize],
    core: (f32, f32),
) -> usize {
    window
        .iter()
        .copied()
        .filter(|row| row_straddles(&rows[*row], core))
        .count()
}

/// Заполнены ли колонки текстом до края.
///
/// У колонки текста строки выключены по формату: последнее слово стоит у
/// правого края колонки, и заполнение около 90 %. У таблицы ячейки короткие,
/// и справа от них пусто: заполнение ниже половины. Замеряем медианой по
/// опорным строкам — одна неполная строка (конец абзаца) ничего не решает.
fn filled_ok(rows: &[Vec<Item>], support: &[usize], core: (f32, f32)) -> Option<(f32, f32)> {
    let (left, right) = column_fills(rows, support, core)?;
    if left < MIN_COLUMN_FILL || right < MIN_COLUMN_FILL {
        return None;
    }
    Some((left, right))
}

/// Заполнение колонок текстом — без порога: медиана по опорным строкам.
fn column_fills(rows: &[Vec<Item>], support: &[usize], core: (f32, f32)) -> Option<(f32, f32)> {
    let mut left_edge = f32::MAX;
    let mut right_edge = f32::MIN;
    for row in support {
        for item in &rows[*row] {
            if item.rect.x1 <= core.0 + EPS {
                left_edge = left_edge.min(item.rect.x0);
            }
            if item.rect.x0 >= core.1 - EPS {
                right_edge = right_edge.max(item.rect.x1);
            }
        }
    }
    if left_edge > right_edge {
        return None;
    }
    let left_width = core.0 - left_edge;
    let right_width = right_edge - core.1;
    if left_width <= 0.0 || right_width <= 0.0 {
        return None;
    }
    let mut left_fills: Vec<f32> = Vec::new();
    let mut right_fills: Vec<f32> = Vec::new();
    for row in support {
        let mut row_left = f32::MIN;
        let mut row_right = f32::MAX;
        for item in &rows[*row] {
            if item.rect.x1 <= core.0 + EPS {
                row_left = row_left.max(item.rect.x1);
            }
            if item.rect.x0 >= core.1 - EPS {
                row_right = row_right.min(item.rect.x0);
            }
        }
        if row_left > f32::MIN {
            left_fills.push((row_left - left_edge) / left_width);
        }
        if row_right < f32::MAX {
            right_fills.push((right_edge - row_right) / right_width);
        }
    }
    Some((median(&left_fills), median(&right_fills)))
}

/// Медиана значений; для пустого списка — ноль.
fn median(values: &[f32]) -> f32 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(f32::total_cmp);
    sorted[sorted.len() / 2]
}

/// Сколько опорных строк имеют текст слева и справа от коридора.
///
/// Опорная строка — та, где промежуток стоит ровно на коридоре: в ней есть
/// и текст слева, и текст справа. Но строка может оказаться опорной и с
/// одной стороны (например, строка таблицы) — вот такие и считаются
/// отдельно.
fn sides_of(rows: &[Vec<Item>], support: &[usize], core: (f32, f32)) -> (usize, usize) {
    let mut before = 0usize;
    let mut after = 0usize;
    for row in support {
        let has_left = rows[*row]
            .iter()
            .any(|item| item.rect.x1 <= core.0 + EPS);
        let has_right = rows[*row]
            .iter()
            .any(|item| item.rect.x0 >= core.1 - EPS);
        if has_left {
            before += 1;
        }
        if has_right {
            after += 1;
        }
    }
    (before, after)
}

/// Есть ли по обе стороны коридора текст, и немало.
///
/// Ячейка таблицы, растянутой на обе колонки, даёт такую же полосу, но по
/// одну сторону от неё — тонкая колонка цифр, а не половина текста.
fn sides_ok(rows: &[Vec<Item>], band: &Band, core: (f32, f32)) -> bool {
    let (mut text_left, mut text_right) = (f32::MAX, f32::MIN);
    let (mut left_words, mut right_words) = (0usize, 0usize);
    for row in &band.rows {
        for item in &rows[*row] {
            text_left = text_left.min(item.rect.x0);
            text_right = text_right.max(item.rect.x1);
            if item.rect.x1 <= core.0 + EPS {
                left_words += 1;
            } else if item.rect.x0 >= core.1 - EPS {
                right_words += 1;
            }
        }
    }
    if text_left > text_right {
        return false;
    }
    if left_words < MIN_SIDE_ROWS || right_words < MIN_SIDE_ROWS {
        return false;
    }
    let width = text_right - text_left;
    let left_width = core.0 - text_left;
    let right_width = text_right - core.1;
    left_width >= width * MIN_COLUMN_SHARE && right_width >= width * MIN_COLUMN_SHARE
}

/// Строка перекрывает коридор: слово лежит поверх него, а широкого
/// промежутка на коридоре нет.
///
/// Слово, начавшееся чуть левее ядра коридора, — это первое слово правой
/// колонки, а не строка во всю ширину: между колонками остаётся промежуток.
fn row_straddles(row: &[Item], core: (f32, f32)) -> bool {
    let overlaps = row
        .iter()
        .any(|item| item.rect.x1 > core.0 + EPS && item.rect.x0 < core.1 - EPS);
    overlaps && gap_at(row, core).is_none()
}

/// Режет полосу по строкам во всю ширину.
///
/// Одиночная строка во всю ширину (заголовок) полосу не режет: её и так
/// видно по вертикали, и порядок чтения разберётся при сортировке. Режут
/// блоки — несколько строк подряд: таблица, врезка.
fn split_band(rows: &[usize], spanning: &[usize]) -> Vec<Vec<usize>> {
    let mut parts: Vec<Vec<usize>> = Vec::new();
    let mut current: Vec<usize> = Vec::new();
    let mut run: Vec<usize> = Vec::new();
    for &row in rows {
        if spanning.contains(&row) {
            run.push(row);
            continue;
        }
        flush_run(&mut run, &mut current, &mut parts);
        current.push(row);
    }
    flush_run(&mut run, &mut current, &mut parts);
    if !current.is_empty() {
        parts.push(current);
    }
    parts
}

/// Оканчивает блок строк во всю ширину: блок из нескольких строк становится
/// отдельной полосой, одиночная строка остаётся в общем потоке.
fn flush_run(run: &mut Vec<usize>, current: &mut Vec<usize>, parts: &mut Vec<Vec<usize>>) {
    if run.is_empty() {
        return;
    }
    if run.len() >= 2 {
        if !current.is_empty() {
            parts.push(std::mem::take(current));
        }
        parts.push(std::mem::take(run));
    } else {
        current.extend(run.iter().copied());
        run.clear();
    }
}

/// Собирает промежутки-кандидаты в группы по правому краю.
fn cluster_gaps(rows: &[Vec<Item>], tables: &[Vec<u32>]) -> Vec<Cluster> {
    let mut gaps: Vec<Gap> = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        let ids: &[u32] = tables.get(index).map(Vec::as_slice).unwrap_or(&[]);
        // Высота текста в строке: максимум по словам строки.
        //
        // Не по двум словам у промежутка: в строке оглавления рядом с
        // промежутком стоят точечные выноски — они низкие, и мера по ним
        // сделала бы промежуток в четыре пункта «межколонником». Высота
        // всей строки берёт настоящий кегль текста.
        let row_height = row
            .iter()
            .map(|item| item.rect.height())
            .fold(0.0f32, f32::max);
        for (position, pair) in row.windows(2).enumerate() {
            // Промежуток внутри одной таблицы межколонником не бывает.
            let left_id = ids.get(position).copied().unwrap_or(0);
            let right_id = ids.get(position + 1).copied().unwrap_or(0);
            if left_id != 0 && left_id == right_id {
                continue;
            }
            let from = pair[0].rect.x1;
            let to = pair[1].rect.x0;
            if to - from <= 0.0 {
                continue;
            }
            // Промежуток должен быть шире буквы: обычный пробел сюда не
            // попадает, а межколонник попадает.
            let height = pair[0].rect.height().min(pair[1].rect.height());
            if to - from < COLUMN_GAP * height {
                continue;
            }
            gaps.push(Gap {
                from,
                to,
                row: index,
                height: row_height,
            });
        }
    }
    gaps.sort_by(|a, b| {
        a.to.partial_cmp(&b.to)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.from.partial_cmp(&b.from).unwrap_or(std::cmp::Ordering::Equal))
    });

    let mut clusters: Vec<Cluster> = Vec::new();
    for gap in gaps {
        match clusters.last_mut() {
            Some(cluster) if (gap.to - cluster.anchor()).abs() <= EDGE_TOLERANCE => {
                cluster.gaps.push(gap);
            }
            _ => clusters.push(Cluster { gaps: vec![gap] }),
        }
    }
    clusters
}

/// Промежуток между соседними словами строки.
#[derive(Debug, Clone, Copy)]
struct Gap {
    /// Правый край слова слева.
    from: f32,
    /// Левый край слова справа.
    to: f32,
    /// Номер строки.
    row: usize,
    /// Высота текста в этой строке — мера для коридора.
    height: f32,
}

/// Группа промежутков, сошедшихся в одном месте по правому краю.
#[derive(Debug, Clone)]
struct Cluster {
    gaps: Vec<Gap>,
}

impl Cluster {
    /// Правый край группы: начало текста справа. У колонки оно постоянно.
    fn anchor(&self) -> f32 {
        self.gaps.first().map(|gap| gap.to).unwrap_or(0.0)
    }

    /// Ядро группы — пересечение её промежутков: коридор между колонками.
    ///
    /// Пересечение, а не объединение: иначе в группу попал бы коридор от
    /// первой строки до последней, а это уже не полоса, а половина страницы.
    fn core(&self) -> (f32, f32) {
        let mut from = f32::MIN;
        let mut to = f32::MAX;
        for gap in &self.gaps {
            from = from.max(gap.from);
            to = to.min(gap.to);
        }
        (from, to)
    }

    /// Строки, в которых промежуток найден: ими коридор подтверждается.
    fn rows(&self) -> Vec<usize> {
        let mut rows: Vec<usize> = Vec::new();
        for gap in &self.gaps {
            if !rows.contains(&gap.row) {
                rows.push(gap.row);
            }
        }
        rows
    }

    /// Мера коридора — медиана высоты букв рядом с ним.
    ///
    /// Не высота страницы: крупная шапка в углу сдвинула бы порог на всю
    /// страницу, и узкий межколонник в основном тексте стал бы «обычным
    /// пробелом». Правило из pdfcraft: колонки меряются текстом колонки.
    fn height(&self) -> f32 {
        let mut heights: Vec<f32> = self
            .gaps
            .iter()
            .map(|gap| gap.height)
            .filter(|height| *height > 0.0)
            .collect();
        if heights.is_empty() {
            return 10.0;
        }
        heights.sort_by(f32::total_cmp);
        heights[heights.len() / 2]
    }
}

/// Самый широкий промежуток строки, приходящийся на коридор `core`: место
/// разрыва (индекс слова справа) и ширина промежутка.
///
/// Промежуток должен быть шире обычного пробела — иначе это строка, идущая
/// через коридор текстом.
fn gap_at(row: &[Item], core: (f32, f32)) -> Option<(usize, f32)> {
    let mut best: Option<(usize, f32)> = None;
    for (position, pair) in row.windows(2).enumerate() {
        let (left, right) = (&pair[0], &pair[1]);
        let gap = right.rect.x0 - left.rect.x1;
        if gap <= 0.0 {
            continue;
        }
        let height = left.rect.height().min(right.rect.height());
        if gap < COLUMN_GAP * height {
            continue;
        }
        if left.rect.x1 > core.1 + EPS || right.rect.x0 < core.0 - EPS {
            continue;
        }
        let wider = match best {
            None => true,
            Some((_, widest)) => gap > widest,
        };
        if wider {
            best = Some((position + 1, gap));
        }
    }
    best
}

/// Индекс элемента, перед которым строка рвётся по полосе `gutter`.
///
/// Разрыв идёт по широкому промежутку, который приходится на коридор. Так
/// строка рвётся и тогда, когда первое слово правой колонки начинается чуть
/// левее ядра коридора: раньше такое слово считалось «идущим через коридор»,
/// и строка не рвалась вовсе — обе колонки склеивались в одну строку.
///
/// Строка, в которой через коридор идёт слово (заголовок, строка таблицы),
/// широкого промежутка на коридоре не даёт и остаётся целой. Строка, целиком
/// лежащая по одну сторону, не рвётся: рвать нечего, иначе у неё отрезалось
/// бы первое слово.
fn break_at(row: &[Item], gutter: &Gutter) -> Option<usize> {
    if let Some((index, _)) = gap_at(row, (gutter.x0, gutter.x1)) {
        return Some(index);
    }

    let mut left = false;
    let mut index: Option<usize> = None;
    for (position, item) in row.iter().enumerate() {
        // Слово перекрывает коридор — строка идёт через него целиком.
        if item.rect.x1 > gutter.x0 + EPS && item.rect.x0 < gutter.x1 - EPS {
            return None;
        }
        if item.rect.x1 <= gutter.x0 + EPS {
            left = true;
        } else if index.is_none() && item.rect.x0 >= gutter.x1 - EPS {
            index = Some(position);
        }
    }
    // Текста слева от коридора нет — строка целиком лежит справа и через
    // коридор не идёт: рвать нечего, иначе у неё отрезалось бы первое слово.
    if !left {
        return None;
    }
    index
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Слово: рамка от `x0` до `x0 + width`, кегль 10.
    fn word(x0: f32, width: f32) -> Item {
        Item::new(Rect::new(x0, 0.0, x0 + width, 10.0), 10.0)
    }

    /// Слово на своей базовой линии: рамка от `x0` до `x0 + width`.
    fn word_at(x0: f32, width: f32, y: f32) -> Item {
        Item::new(Rect::new(x0, y, x0 + width, y + 10.0), 10.0)
    }

    /// Слова колонки от `from` до `to` на базовой линии `y`.
    ///
    /// Последнее слово дотягивается до `to`: у колонки, выключенной по
    /// формату, правый край стоит на одном месте.
    fn column_words(from: f32, to: f32, y: f32) -> Vec<Item> {
        let mut items = Vec::new();
        let mut x = from;
        while x + 24.0 < to {
            items.push(word_at(x, 20.0, y));
            x += 24.0;
        }
        if to - x >= 6.0 {
            items.push(word_at(x, to - x, y));
        }
        items
    }

    /// Страница в две колонки: левая кончается на `left_end`, правая
    /// начинается на `right`.
    fn two_columns(y: f32, left_end: f32, right: f32) -> Vec<Item> {
        let mut items = column_words(50.0, left_end, y);
        items.extend(column_words(right, 560.0, y));
        items
    }

    #[test]
    fn a_gutter_between_two_columns_is_found() {
        // Левая колонка: слова от 50 до 304. Правая: от 318. Строки двух
        // колонок идут вперемешку, и часть из них слипается — так и выглядит
        // страница с двумя колонками.
        let mut rows = Vec::new();
        for index in 0..6 {
            let mut left = Vec::new();
            let mut x = 50.0;
            for _ in 0..8 {
                left.push(word(x, 30.0));
                x += 32.0;
            }
            let mut right = Vec::new();
            let mut x = 318.0;
            for _ in 0..8 {
                right.push(word(x, 30.0));
                x += 32.0;
            }
            match index % 2 {
                0 => rows.push(left),
                _ => {
                    let mut merged = left;
                    merged.extend(right);
                    rows.push(merged);
                }
            }
        }
        let split = plan(&rows);
        assert_eq!(split.count, 2, "{split:?}");
        // Слипшаяся строка рвётся по межколоннику — на восьмом слове.
        let merged = rows
            .iter()
            .position(|row| row.len() == 16)
            .expect("слипшаяся строка");
        assert_eq!(split.breaks[merged], vec![8], "{:?}", split.breaks[merged]);
        // Строка, целиком лежащая в колонке, не рвётся.
        let plain = rows.iter().position(|row| row.len() == 8).expect("простая строка");
        assert!(split.breaks[plain].is_empty());
    }

    #[test]
    fn a_narrow_gutter_is_still_a_column() {
        // Узкий межколонник: десять пунктов при десяти пунктах текста
        // (как в статьях, свёрстанных в две колонки без `\columnsep`).
        let mut rows = Vec::new();
        for index in 0..6 {
            let y = 700.0 - index as f32 * 14.0;
            rows.push(two_columns(y, 290.0, 300.0));
        }
        let split = plan(&rows);
        assert_eq!(split.count, 2, "{split:?}");
        assert!(split.bands[0].gutters[0].x1 - split.bands[0].gutters[0].x0 >= 8.0, "{split:?}");
    }

    #[test]
    fn a_gap_inside_a_column_is_not_a_gutter() {
        // Внутри левой колонки у трёх строк подряд случился широкий пробел.
        // Коридором он не является: в соседних строках через это место идёт
        // текст. Настоящий межколонник при этом находится и находится
        // правильно.
        let mut rows = Vec::new();
        for index in 0..6 {
            let y = 700.0 - index as f32 * 14.0;
            let mut items = Vec::new();
            if index < 3 {
                // Строка с дырой: слова до 140 и после 170.
                items.extend(column_words(50.0, 140.0, y));
                items.extend(column_words(170.0, 290.0, y));
            } else {
                // Обычная строка: текст идёт через это место.
                items.extend(column_words(50.0, 290.0, y));
            }
            items.extend(column_words(320.0, 560.0, y));
            rows.push(items);
        }
        let split = plan(&rows);
        assert_eq!(split.count, 2, "{split:?}");
        // Дыра внутри колонки полосой не стала: нашёлся только настоящий
        // межколонник.
        assert!(split.bands[0].gutters[0].x0 >= 280.0, "{split:?}");
    }

    #[test]
    fn a_heading_across_the_columns_does_not_cancel_them() {
        // Заголовок на всю ширину стоит над колонками и пересекает коридор.
        let mut rows = Vec::new();
        for index in 0..6 {
            let y = 700.0 - index as f32 * 14.0;
            rows.push(two_columns(y, 290.0, 320.0));
        }
        let mut heading = Vec::new();
        let mut x = 50.0;
        while x + 20.0 <= 560.0 {
            heading.push(word_at(x, 20.0, 760.0));
            x += 24.0;
        }
        rows.push(heading);
        let split = plan(&rows);
        assert_eq!(split.count, 2, "{split:?}");
    }

    #[test]
    fn a_wide_table_in_the_middle_splits_the_page_into_bands() {
        // Сверху две колонки, посреди таблица на всю ширину, снизу снова две
        // колонки. Таблица не должна отменять колонки ни сверху, ни снизу.
        let mut rows = Vec::new();
        for index in 0..4 {
            let y = 700.0 - index as f32 * 14.0;
            rows.push(two_columns(y, 290.0, 320.0));
        }
        // Таблица: три строки во всю ширину.
        for index in 0..3 {
            let y = 630.0 - index as f32 * 14.0;
            rows.push(column_words(50.0, 560.0, y));
        }
        for index in 0..4 {
            let y = 570.0 - index as f32 * 14.0;
            rows.push(two_columns(y, 290.0, 320.0));
        }
        let split = plan(&rows);
        assert_eq!(split.count, 2, "{split:?}");
        // Полос стало три: верхние колонки, таблица, нижние колонки.
        assert_eq!(split.bands.len(), 3, "{split:?}");
        assert_eq!(split.bands[0].gutters.len(), 1, "{split:?}");
        assert_eq!(split.bands[1].gutters.len(), 0, "{split:?}");
        assert_eq!(split.bands[2].gutters.len(), 1, "{split:?}");
    }

    #[test]
    fn a_narrow_column_of_a_table_is_not_a_column() {
        // Таблица, растянутая на всю ширину: справа тонкая колонка цифр.
        let mut rows = Vec::new();
        for _ in 0..6 {
            let mut items = Vec::new();
            let mut x = 54.0;
            for _ in 0..16 {
                items.push(word(x, 28.0));
                x += 30.0;
            }
            items.push(word(531.0, 10.0));
            rows.push(items);
        }
        let split = plan(&rows);
        assert_eq!(split.count, 1, "{split:?}");
    }

    #[test]
    fn a_single_column_page_is_left_alone() {
        let mut rows = Vec::new();
        for _ in 0..8 {
            let mut items = Vec::new();
            let mut x = 50.0;
            for _ in 0..20 {
                items.push(word(x, 22.0));
                x += 24.0;
            }
            rows.push(items);
        }
        let split = plan(&rows);
        assert_eq!(split.count, 1, "{split:?}");
        assert!(split.breaks.iter().all(|b| b.is_empty()));
    }

    #[test]
    fn a_single_wide_space_is_not_a_column() {
        // Один широкий пробел в одной строке — ещё не колонка.
        let mut items = Vec::new();
        let mut x = 50.0;
        for _ in 0..6 {
            items.push(word(x, 20.0));
            x += 24.0;
        }
        items.push(word(220.0, 20.0));
        let split = plan(&[items]);
        assert_eq!(split.count, 1, "{split:?}");
    }

    #[test]
    fn justified_lines_with_moving_spaces_are_not_a_column() {
        // Выключенная по формату строка: широкие пробелы стоят в разных
        // местах от строки к строке, и колонки за ними нет.
        let mut rows = Vec::new();
        for index in 0..6 {
            let y = 700.0 - index as f32 * 14.0;
            let mut items = Vec::new();
            let mut x = 50.0;
            for _ in 0..5 {
                items.push(word_at(x, 20.0, y));
                x += 24.0;
            }
            // Пробел в разном месте на каждой строке.
            let gap_at = 170.0 + index as f32 * 12.0;
            items.push(word_at(gap_at, 20.0, y));
            let mut x = gap_at + 44.0;
            while x + 20.0 <= 540.0 {
                items.push(word_at(x, 20.0, y));
                x += 24.0;
            }
            rows.push(items);
        }
        let split = plan(&rows);
        assert_eq!(split.count, 1, "{split:?}");
    }

    #[test]
    fn a_bullet_is_not_a_column() {
        // Слева от разрыва — только маркер: текста с той стороны нет.
        let mut rows = Vec::new();
        for _ in 0..8 {
            let mut items = vec![word(50.0, 5.0)];
            let mut x = 80.0;
            for _ in 0..10 {
                items.push(word(x, 30.0));
                x += 32.0;
            }
            rows.push(items);
        }
        let split = plan(&rows);
        assert_eq!(split.count, 1, "{split:?}");
    }

    #[test]
    fn a_gutter_without_text_on_both_sides_is_not_a_column() {
        // Промежуток повторяется на многих строках, но текста справа от него
        // нет: это отступ, а не межколонник. Опора должна быть с обеих сторон
        // (правило pdfcraft).
        let mut rows = Vec::new();
        for index in 0..8 {
            let y = 700.0 - index as f32 * 14.0;
            let mut items = Vec::new();
            let mut x = 50.0;
            for _ in 0..8 {
                items.push(word_at(x, 20.0, y));
                x += 24.0;
            }
            // Слева от разрыва текст есть, справа — пусто до конца строки.
            items.push(word_at(290.0, 20.0, y));
            rows.push(items);
        }
        let split = plan(&rows);
        assert_eq!(split.count, 1, "{split:?}");
    }

    #[test]
    fn a_gutter_crossed_as_often_as_supported_is_not_a_column() {
        // Коридор подтверждают три строки, и три строки рядом с ними идут
        // через него текстом: значит это дыра, а не граница колонок. Строки
        // чередуются, чтобы полоса не разрезалась на части.
        let mut rows = Vec::new();
        for index in 0..6 {
            let y = 700.0 - index as f32 * 14.0;
            if index % 2 == 0 {
                // Строка с промежутком ровно на коридоре.
                rows.push(two_columns(y, 290.0, 320.0));
            } else {
                // Строка, проходящая через коридор текстом.
                let mut items = column_words(50.0, 290.0, y);
                items.extend(column_words(296.0, 560.0, y));
                rows.push(items);
            }
        }
        let split = plan(&rows);
        assert_eq!(split.count, 1, "{split:?}");
    }

    #[test]
    fn a_table_with_short_cells_is_not_two_columns() {
        // Таблица на всю ширину: в каждой строке текст только слева, а
        // справа пусто до следующей колонки таблицы. Коридор между колонками
        // таблицы не должен превращать страницу в колонки текста.
        let mut rows = Vec::new();
        for index in 0..8 {
            let y = 700.0 - index as f32 * 14.0;
            let mut items = Vec::new();
            let mut x = 50.0;
            for _ in 0..6 {
                items.push(word_at(x, 20.0, y));
                x += 24.0;
            }
            // Ячейка правой колонки таблицы — узкая, текста справа мало.
            items.push(word_at(320.0, 20.0, y));
            rows.push(items);
        }
        let split = plan(&rows);
        assert_eq!(split.count, 1, "{split:?}");
    }

    #[test]
    fn a_big_heading_does_not_raise_the_gutter_threshold() {
        // Сверху крупная шапка, снизу обычный текст в две колонки. Мера
        // коридора — высота букв у самого коридора, а не по странице: иначе
        // крупная шапка подняла бы порог и узкий межколонник пропал бы.
        let mut rows = Vec::new();
        for index in 0..20 {
            let y = 900.0 - index as f32 * 20.0;
            let mut heading = Vec::new();
            let mut x = 50.0;
            while x + 20.0 <= 560.0 {
                heading.push(Item::new(Rect::new(x, y, x + 20.0, y + 40.0), 40.0));
                x += 24.0;
            }
            rows.push(heading);
        }
        for index in 0..6 {
            let y = 500.0 - index as f32 * 14.0;
            rows.push(two_columns(y, 290.0, 302.0));
        }
        let split = plan(&rows);
        assert_eq!(split.count, 2, "{split:?}");
        // Коридор нашёлся в нижней полосе, а не в шапке.
        let gutter = split
            .bands
            .iter()
            .flat_map(|band| band.gutters.iter())
            .next()
            .expect("коридор");
        assert!(gutter.x0 >= 280.0, "{split:?}");
    }

    #[test]
    fn a_row_on_one_side_of_the_gutter_is_not_broken() {
        // Две колонки текста, а под ними — строки, целиком лежащие по одну
        // сторону межколонника: врезка с отступом в правой колонке и хвост
        // левой. Рвать их нечего: у строки, целиком лежащей справа, разрыв
        // отрезал бы первое слово — и оно уезжало бы отдельным абзацем.
        let mut rows = Vec::new();
        for index in 0..6 {
            let y = 700.0 - index as f32 * 14.0;
            rows.push(two_columns(y, 304.0, 318.0));
        }
        for index in 0..6 {
            let y = 600.0 - index as f32 * 14.0;
            rows.push(column_words(326.0, 560.0, y));
        }
        for index in 0..6 {
            let y = 500.0 - index as f32 * 14.0;
            rows.push(column_words(50.0, 304.0, y));
        }

        let split = plan(&rows);
        assert_eq!(split.count, 2, "{split:?}");
        for (index, breaks) in split.breaks.iter().enumerate() {
            if index < 6 {
                assert_eq!(breaks.len(), 1, "строка {index} идёт через коридор: {breaks:?}");
            } else {
                assert!(
                    breaks.is_empty(),
                    "строка {index} лежит по одну сторону коридора: {breaks:?}"
                );
            }
        }
    }

    #[test]
    fn a_gap_inside_a_table_is_not_a_gutter() {
        // Таблица в две ячейки: обе заполнены до края, и зазор между ними
        // такой же широкий, как между текстовыми колонками. Без знания о
        // таблице страница разъезжалась бы на две колонки, а таблица
        // читалась бы по столбцам, а не по строкам.
        let mut rows = Vec::new();
        for index in 0..6 {
            let y = 700.0 - index as f32 * 14.0;
            let mut items = Vec::new();
            // Левая ячейка: слова от 50 до 238.
            let mut x = 50.0;
            while x + 20.0 <= 238.0 {
                items.push(word_at(x, 20.0, y));
                x += 24.0;
            }
            // Правая ячейка: слова от 250 до 558.
            let mut x = 250.0;
            while x + 20.0 <= 558.0 {
                items.push(word_at(x, 20.0, y));
                x += 24.0;
            }
            rows.push(items);
        }
        let left = rows[0]
            .iter()
            .filter(|item| item.rect.x1 <= 238.5)
            .count();

        // Без знания о таблице зазор внутри неё — обычный межколонник.
        let split = plan(&rows);
        assert_eq!(split.count, 2, "{split:?}");
        assert_eq!(split.breaks[0], vec![left], "{:?}", split.breaks[0]);

        // С таблицей зазор внутри неё межколонником не считается: страница
        // остаётся одной колонкой, а строки таблицы не рвутся.
        let ids: Vec<Vec<u32>> = rows
            .iter()
            .map(|row| vec![1u32; row.len()])
            .collect();
        let split = plan_with_tables(&rows, &ids);
        assert_eq!(split.count, 1, "{split:?}");
        assert!(
            split.breaks.iter().all(|row| row.is_empty()),
            "строки таблицы рваться не должны: {split:?}"
        );
    }

    #[test]
    fn a_gutter_confirmed_above_is_taken_by_the_band_below() {
        // Полоса, где колонки не подтвердились: слева короткий список, а
        // коридор между колонками перекрыт. Коридор подтверждён в полосе
        // выше — значит, есть он и здесь: без него строки полосы слиплись бы
        // в одну, и в буфер выделения попал бы чужой столбец.
        let mut rows = Vec::new();
        // Верхняя полоса: две настоящие колонки.
        for index in 0..6 {
            let y = 700.0 - index as f32 * 14.0;
            rows.push(two_columns(y, 288.0, 300.0));
        }
        // Заголовок во всю ширину: он отделяет полосы друг от друга.
        for index in 0..2 {
            let y = 600.0 - index as f32 * 14.0;
            let mut items = Vec::new();
            let mut x = 50.0;
            while x + 20.0 <= 560.0 {
                items.push(word_at(x, 20.0, y));
                x += 22.0;
            }
            rows.push(items);
        }
        // Нижняя полоса: слева короткий список, справа колонка на месте.
        for index in 0..6 {
            let y = 560.0 - index as f32 * 14.0;
            let mut items = column_words(50.0, 190.0, y);
            items.extend(column_words(300.0, 560.0, y));
            rows.push(items);
        }

        let split = plan(&rows);
        assert_eq!(split.count, 2, "{split:?}");
        // Коридор подтверждён в верхней полосе...
        let upper = &split.bands[0];
        assert_eq!(upper.gutters.len(), 1, "{split:?}");
        // ...и нижняя полоса его получила: её строки разошлись по колонкам.
        let lower = split.bands.last().expect("нижняя полоса");
        assert_eq!(lower.gutters.len(), 1, "{split:?}");
        assert!(
            lower.gutters[0].x0 <= 288.0 && lower.gutters[0].x1 >= 300.0,
            "{split:?}"
        );
        // Разрыв — между коротким списком и колонкой: на шестом слове.
        assert_eq!(split.breaks[8], vec![6], "{:?}", split.breaks[8]);
    }

    #[test]
    fn a_right_column_starting_inside_the_gutter_is_still_broken() {
        // Правая колонка начинается чуть левее ядра коридора: её первое слово
        // лежит поверх коридора, но между колонками остаётся промежуток.
        // Раньше такая строка не рвалась вовсе — обе колонки склеивались.
        let mut rows = Vec::new();
        for index in 0..6 {
            let y = 700.0 - index as f32 * 14.0;
            rows.push(two_columns(y, 290.0, 320.0));
        }
        let mut row = column_words(50.0, 290.0, 690.0);
        row.extend(column_words(300.0, 560.0, 690.0));
        rows.push(row);

        let split = plan(&rows);
        assert_eq!(split.count, 2, "{split:?}");
        let first_right = rows[6]
            .iter()
            .position(|item| item.rect.x0 >= 299.0)
            .expect("правая колонка");
        assert_eq!(split.breaks[6], vec![first_right], "{:?}", split.breaks[6]);
    }
}
