/**
 * Выделение текста — своими прямоугольниками.
 *
 * ## Почему не браузерная подсветка
 *
 * Браузер красит выделение **по глифам**: прямоугольник строится по буквам, и
 * пробелы между словами в него не попадают. В выключенной по формату строке
 * (а в журнальных статьях она выключена почти всегда) промежутки между словами
 * широкие, и подсветка рассыпается на куски: видно слова, а между ними —
 * белые полосы. В колонках это выглядит вдвое хуже: страница в две колонки
 * превращается в набор обрывков, и слова выглядят обведёнными по отдельности.
 *
 * ## Как это делают нормальные просмотрщики
 *
 * MuPDF (`fz_stext_page` и `fz_highlight_selection`) и Poppler (Okular) рисуют
 * выделение **прямоугольниками строк** по разбору страницы: у строки есть
 * рамка, и подсветка — её часть. Порядок обхода при этом остаётся **потоком
 * текста**: строки страницы уже переставлены по колонкам (`ops::columns`), и
 * копирование идёт по колонкам, а не зигзагом по странице. Так же ведут себя
 * Acrobat и Preview: выделение, перешедшее через колонку, идёт сверху вниз по
 * левой колонке и только потом — по правой. Poppler отдельно чинил именно
 * это: «текст с несколькими колонками выделялся не по потоку» (BZ#467285).
 *
 * ## Здесь
 *
 * Подсветку рисуем сами — по рамкам слов, которые отдаёт ядро
 * (`TextLineBox.words`). Рамки настоящие: из файла, а не вычисленные из
 * начертания, поэтому прямоугольник ложится точно на напечатанное слово.
 *
 * Само выделение остаётся браузерным: порядок элементов в слое уже
 * column-wise, и браузер сам выбирает нужный кусок, сам же копирует его и
 * сам отдаёт его в буфер. Меняется только рисунок — с глифов на слова.
 *
 * ## Почему слой разбит по словам, а не по строкам
 *
 * Раньше элементом слоя была строка целиком: браузер раскладывал её
 * пропорционально, а мы растягивали результат по ширине строки
 * (`widthRatio` в `PageView`). На обычной статье это незаметно — слова в
 * строке стоят рядом. В бланке с таблицей (заявка, акт, счёт) ячейки стоят
 * на странице в далёких друг от друга местах, и браузер разложил слова строки
 * по ширине равномерно: мышь над ячейкой «Фамилия» попадала в соседнюю,
 * выделение брало чужой текст, а подсветка уезжала в соседнюю ячейку.
 *
 * Слой из слов даёт геометрию ровно ту, что в файле: у каждого слова своя
 * рамка, и браузер выбирает именно то слово, под которым стоит курсор.
 * Порядок элементов в слое остаётся потоком текста, поэтому копирование и
 * выделение через колонку идут так же, как прежде.
 */

import { memo } from 'react';

import type { PageTextLayer, TextWordBox } from '../api/types';

/** Прямоугольник выделения в пунктах страницы. */
export interface SelectionBox {
  left: number;
  top: number;
  width: number;
  height: number;
}

/** Выделенное слово: где оно на странице и какая его часть выбрана. */
interface SelectedWord {
  /** Номер строки в слое. */
  line: number;
  /** Номер слова в строке. */
  word: number;
  /** Выбранная часть текста слова. */
  text: string;
  /** Рамка выбранной части слова. */
  box: SelectionBox;
  /** Кегль слова — по нему видно, где кончается ячейка таблицы. */
  fontSize: number;
}

/**
 * Где узел стоит по отношению к другому: −1 раньше, +1 позже, 0 тот же.
 *
 * Порядок в документе — единственный, кто знает, что страница идёт раньше
 * другой: нумерация страниц после перестановки в левой панели ему не
 * противоречит, а вот порядок элементов в слое всегда остаётся тем, в каком
 * страницы показываются.
 */
function position(a: Node, b: Node): number {
  const relation = a.compareDocumentPosition(b);
  if (relation & Node.DOCUMENT_POSITION_FOLLOWING) return -1;
  if (relation & Node.DOCUMENT_POSITION_PRECEDING) return 1;
  return 0;
}

/** Элемент слоя, в котором живёт узел: само слово или его родитель. */
function wordElement(node: Node): HTMLElement | null {
  const element = node instanceof Element ? node : node.parentElement;
  return element?.closest<HTMLElement>('span[data-word]') ?? null;
}

/** Номер слова в списке слов страницы. */
function wordIndex(spans: HTMLElement[], node: Node): number {
  const span = wordElement(node);
  if (!span) return -1;
  const index = spans.indexOf(span);
  return index >= 0 ? index : -1;
}

/**
 * Контейнер ячейки таблицы, в котором стоит узел.
 *
 * Ячейка — контейнер, занимающий всю ячейку, вместе с пустым полем под
 * текстом (см. `PageView`). По нему видно, где ячейка кончилась.
 */
function cellElement(node: Node): HTMLElement | null {
  const element = node instanceof Element ? node : node.parentElement;
  return element?.closest<HTMLElement>('span[data-cell]') ?? null;
}

/**
 * Границы выделения внутри ячейки: первое и последнее слово ячейки.
 *
 * Курсор в пустом поле ячейки не должен утягивать выделение в соседнюю
 * строку таблицы: для него границы выделения — края ячейки.
 */
function cellBounds(cell: HTMLElement, spans: HTMLElement[]): { from: number; to: number } | null {
  const inside = Array.from(cell.querySelectorAll<HTMLElement>('span[data-word]'));
  if (inside.length === 0) return null;
  const first = spans.indexOf(inside[0]);
  const last = spans.indexOf(inside[inside.length - 1]);
  if (first < 0 || last < 0) return null;
  return { from: first, to: last };
}

/**
 * Ключ ячейки слова: таблица, ряд и столбец.
 *
 * Пустая строка — слово вне таблицы.
 */
function cellOf(layer: PageTextLayer, line: number, word: number): string {
  const cell = layer.lines[line]?.words[word]?.tableCell;
  return cell ? `${cell.tableId}:${cell.row}:${cell.col}` : '';
}

/**
 * Ключ ячейки слова по его месту в слое.
 */
function cellOfSpan(spans: HTMLElement[], index: number, layer: PageTextLayer): string {
  const span = spans[index];
  if (!span) return '';
  return cellOf(layer, Number(span.dataset.line), Number(span.dataset.word));
}

/**
 * Граница выделения: узел и смещение в нём.
 */
interface Boundary {
  node: Node;
  offset: number;
}

/**
 * Слово рядом с границей выделения — до неё или после.
 *
 * Граница выделения не обязана стоять в букве: человек может начать тянуть
 * в пустом поле ячейки, и тогда узел границы — контейнер ячейки, а не слово.
 * Раньше такое выделение разворачивалось до первого и последнего слова ячейки
 * — и подсветка накрывала ячейку целиком, хотя человек тянул по двум словам.
 * Теперь граница стоит у ближайшего слова.
 */
function neighbourWord(
  boundary: Boundary,
  spans: HTMLElement[],
  before: boolean,
): HTMLElement | null {
  const node = boundary.node;
  const element = node instanceof Element ? node : node.parentElement;
  if (!element) return null;
  // Граница в элементе: позиция — между его детьми.
  if (node instanceof Element) {
    const children = Array.from(element.childNodes);
    const child = children[before ? boundary.offset - 1 : boundary.offset];
    if (child instanceof Element) {
      const own = child.closest<HTMLElement>('span[data-word]');
      if (own) return own;
      // Контейнер ячейки: берём первое или последнее слово внутри него.
      const inner = Array.from(child.querySelectorAll<HTMLElement>('span[data-word]'));
      if (inner.length > 0) return before ? inner[inner.length - 1] : inner[0];
    }
  }
  // По порядку в документе: ближайшее слово с нужной стороны.
  const ordered = before ? [...spans].reverse() : spans;
  for (const span of ordered) {
    if (node.contains(span)) continue;
    const relation = node.compareDocumentPosition(span);
    const flag = before ? Node.DOCUMENT_POSITION_PRECEDING : Node.DOCUMENT_POSITION_FOLLOWING;
    if (relation & flag) return span;
  }
  return null;
}

/**
 * Границы выделения внутри страницы: с какого слова по какое.
 *
 * Границы выделения не обязаны попадать в слово: начало может стоять в пустоте
 * между словами (там узел — сам слой), конец — где угодно. Тогда берём всю
 * страницу или её часть, а страницу, которая целиком вне выделения, отбрасываем.
 */
function rangeBounds(
  range: Range,
  element: HTMLElement,
  spans: HTMLElement[],
): { from: number; to: number } | null {
  const startInside = element.contains(range.startContainer);
  const endInside = element.contains(range.endContainer);

  if (!startInside && !endInside) {
    // Страница целиком вне выделения: либо до его начала, либо после конца.
    if (position(range.startContainer, element) > 0) return null;
    if (position(range.endContainer, element) < 0) return null;
    return { from: 0, to: spans.length - 1 };
  }

  let from = 0;
  let to = spans.length - 1;
  if (startInside) {
    const index = wordIndex(spans, range.startContainer);
    // Начало между словами — слой целиком: берём с первого слова.
    if (index >= 0) from = index;
    else {
      // Граница в пустом поле: берём слово рядом с ней, а не всю ячейку.
      const span = neighbourWord(
        { node: range.startContainer, offset: range.startOffset },
        spans,
        false,
      );
      const near = span ? spans.indexOf(span) : -1;
      if (near >= 0) from = near;
      else {
        // Слой целиком: выделение начинается с первого слова страницы, а не
        // с начала ячейки — иначе оно захватило бы половину документа.
        const cell = cellElement(range.startContainer);
        const bounds = cell ? cellBounds(cell, spans) : null;
        if (bounds) from = bounds.from;
      }
    }
  }
  if (endInside) {
    const index = wordIndex(spans, range.endContainer);
    // Конец между словами — слой целиком: берём до последнего слова.
    if (index >= 0) to = index;
    else {
      // Конец в пустом поле — слово рядом с ним: выделение не должно
      // проваливаться в строку таблицы под ячейкой.
      const span = neighbourWord(
        { node: range.endContainer, offset: range.endOffset },
        spans,
        true,
      );
      const near = span ? spans.indexOf(span) : -1;
      if (near >= 0) to = near;
      else {
        const cell = cellElement(range.endContainer);
        const bounds = cell ? cellBounds(cell, spans) : null;
        if (bounds) to = bounds.to;
      }
    }
  }
  // Выделение, сделанное справа налево: начало позже конца.
  if (from > to) {
    const swap = from;
    from = to;
    to = swap;
  }
  return { from, to };
}

/**
 * Выделенные слова — по страницам.
 *
 * Обход идёт по словам страницы, а не по всем узлам документа: страниц в
 * открытом документе может быть тысячи, а слов на видимых — сотни.
 */
function selectedWords(
  selection: Selection | null,
  layers: Map<number, PageTextLayer>,
  elements: Map<number, HTMLElement>,
): Map<number, SelectedWord[]> {
  const result = new Map<number, SelectedWord[]>();
  if (!selection || selection.rangeCount === 0 || selection.isCollapsed) return result;
  // Слово может попасть в два диапазона: браузер при выделении по разрозненным
  // элементам их иногда даёт несколько. В тексте слово должно стоять один раз.
  const seen = new Map<number, Set<string>>();

  for (let index = 0; index < selection.rangeCount; index += 1) {
    const range = selection.getRangeAt(index);
    for (const [page, layer] of layers) {
      const element = elements.get(page);
      if (!element) continue;
      const spans = Array.from(element.querySelectorAll<HTMLElement>('span[data-word]'));
      if (spans.length === 0) continue;
      const bounds = rangeBounds(range, element, spans);
      if (!bounds) continue;

      // Выделение внутри одной ячейки не выходит за её пределы.
      //
      // Слова ячейки стоят в слое рядом со словами соседних, и отрезок
      // индексов между началом и концом прошёл бы по ним: в таблице с
      // объединёнными рядами это и выглядит как «выделилась половина
      // ячейки». Внутри ячейки берём только её слова.
      const firstCell = cellOfSpan(spans, bounds.from, layer);
      const lastCell = cellOfSpan(spans, bounds.to, layer);
      const insideCell = firstCell !== '' && firstCell === lastCell ? firstCell : '';

      for (let i = bounds.from; i <= bounds.to; i += 1) {
        const span = spans[i];
        const node = span.firstChild;
        if (!node || node.nodeType !== Node.TEXT_NODE) continue;
        const text = node.textContent ?? '';
        if (text.length === 0) continue;

        const line = Number(span.dataset.line);
        const word = Number(span.dataset.word);
        const source = layer.lines[line]?.words[word];
        if (!source) continue;
        if (insideCell !== '' && cellOf(layer, line, word) !== insideCell) continue;

        // Выбранная часть слова: края выделения могут резать слово пополам.
        let start = 0;
        let end = text.length;
        if (range.startContainer === node) start = Math.min(range.startOffset, text.length);
        if (range.endContainer === node) end = Math.min(range.endOffset, text.length);
        if (end <= start) continue;

        // Рамка символов у нас нет, а слово — единая рамка из файла, поэтому
        // обрезанную часть считаем пропорционально длине слова.
        const length = Math.max(1, text.length);
        const from = start / length;
        const to = end / length;

        const list = result.get(page) ?? [];
        const marks = seen.get(page) ?? new Set<string>();
        const key = `${line}:${word}`;
        if (marks.has(key)) continue;
        marks.add(key);
        seen.set(page, marks);
        list.push({
          line,
          word,
          text: text.slice(start, end),
          fontSize: source.fontSize,
          box: {
            left: source.left + from * source.width,
            // По чернилам, если ядро их отдало: подсветка ложится на сам
            // глиф, а не на всю высоту строки.
            top: source.inkTop ?? source.top,
            width: (to - from) * source.width,
            height: source.inkHeight ?? source.height,
          },
        });
        result.set(page, list);
      }
    }
  }
  return result;
}

/** Объединение рамок: прямоугольник, накрывающий все. */
function union(boxes: SelectionBox[]): SelectionBox {
  let left = Number.POSITIVE_INFINITY;
  let top = Number.POSITIVE_INFINITY;
  let right = Number.NEGATIVE_INFINITY;
  let bottom = Number.NEGATIVE_INFINITY;
  for (const box of boxes) {
    if (box.left < left) left = box.left;
    if (box.top < top) top = box.top;
    if (box.left + box.width > right) right = box.left + box.width;
    if (box.top + box.height > bottom) bottom = box.top + box.height;
  }
  return { left, top, width: right - left, height: bottom - top };
}

/**
 * Разрыв между словами, за которым начинается соседняя ячейка.
 *
 * Строка таблицы в Word — одна строка текстового слоя: слова разных ячеек
 * стоят на одной базовой линии, и между ними пустое поле шириной в несколько
 * кеглей. Склеивать такие слова в один прямоугольник нельзя — подсветка легла
 * бы через все ячейки строки, и выделенное в одной ячейке выглядело бы как
 * выделенная вся строка.
 *
 * Внутри ячейки слова разведены пробелом в четверть кегля, изредка в
 * половину; в выключенном по ширине тексте пробел доходит до кегля и
 * больше. Поэтому одного кегля для границы мало: разрывы такого размера
 * встречаются и внутри фразы. Кегль — нижняя граница поиска, а признаком
 * границы остаётся повторяющийся левый край (см. `EDGE_REPEATS`).
 *
 * Замер на отчёте о НИР (35 страниц, 1041 граница ячеек) и на статье с
 * двумя колонками: порог в кегль даёт 976 разорванных границ, 67 лишних
 * разрывов и 27 разрывов посреди прозы.
 */
const CELL_GAP_EM = 1.0;

/**
 * Разрыв, за которым соседняя ячейка начинается в любом случае.
 *
 * Между колонками таблицы пустое поле шириной в несколько кеглей, и такой
 * разрыв встречается даже там, где левый край следующей ячейки больше нигде
 * не повторяется.
 */
const WIDE_GAP_EM = 2.5;

/**
 * Насколько точно должен совпасть левый край, чтобы считать его границей.
 *
 * Граница ячейки — вертикальная черта: левый край следующей ячейки стоит на
 * одном и том же месте в каждой строке таблицы. У выключенного по ширине
 * текста левый край следующего слова так не стоит — он гуляет по строке.
 */
const EDGE_TOL_EM = 0.2;

/**
 * Сколько раз левый край повторяется на странице — столько он и граница.
 *
 * Граница ячейки стоит на одном месте в каждой строке таблицы, и повторов
 * у неё много. Два повтора — случайное совпадение: в выключенном по ширине
 * тексте слово то и дело встаёт на чужое место. Четыре — уже признак
 * границы: столько повторов у края ячейки на страницах отчёта.
 */
const EDGE_REPEATS = 4;

/**
 * Группа слов: внутри неё слова разведены пробелом не шире четверти кегля,
 * а за её пределами начинается следующая ячейка.
 */
const GROUP_GAP_EM = 0.6;

/** Левые края групп: слой меняется редко, считать их каждый раз незачем. */
const edgeCache = new WeakMap<PageTextLayer, number[]>();

/**
 * Левые края групп слов страницы.
 *
 * Группа — ряд слов, разведённых пробелом. Её левый край — начало ячейки,
 * и в таблице он повторяется от строки к строке.
 */
function groupStarts(layer: PageTextLayer): number[] {
  const cached = edgeCache.get(layer);
  if (cached) return cached;
  const starts: number[] = [];
  for (const line of layer.lines) {
    let previous: TextWordBox | undefined;
    for (const word of line.words) {
      if (previous) {
        const em = Math.max(previous.fontSize, word.fontSize, 1);
        const gap = word.left - (previous.left + previous.width);
        if (gap <= em * GROUP_GAP_EM) {
          previous = word;
          continue;
        }
      }
      starts.push(word.left);
      previous = word;
    }
  }
  edgeCache.set(layer, starts);
  return starts;
}

/**
 * Левый край, который на странице повторяется, — это граница ячейки.
 *
 * В таблице край следующей ячейки стоит на одном и том же месте в каждой
 * строке. У выключенного по ширине текста левый край следующего слова так не
 * стоит — он гуляет по строке.
 */
function isEdge(left: number, em: number, starts: number[]): boolean {
  const tolerance = em * EDGE_TOL_EM;
  let hits = 0;
  for (const start of starts) {
    if (Math.abs(start - left) <= tolerance) {
      hits += 1;
      if (hits >= EDGE_REPEATS) return true;
    }
  }
  return false;
}

/**
 * Начинается ли за этим словом соседняя ячейка.
 *
 * Признака три, и все три нужны: между словами есть разрыв, следующее слово
 * не продолжение перенесённого слова, и его левый край повторяется на
 * странице — то есть это начало ячейки, а не пробел при выключке по ширине.
 *
 * Левый край ушедшего слова смотреть не надо: в таблице он повторяется
 * так же, как левый край следующей ячейки, и это условие гасило
 * половину настоящих границ (замер: 795 разорванных границ вместо 976).
 */
function isCellStart(previous: SelectedWord, word: SelectedWord, starts: number[]): boolean {
  const em = Math.max(previous.fontSize, word.fontSize, 1);
  const gap = word.box.left - (previous.box.left + previous.box.width);
  if (gap <= em * CELL_GAP_EM) return false;
  // Перенос по слогам: «пре-» в конце строки — это то же слово. Знак переноса
  // бывает и обычным дефисом, и мягким, и служебным (U+FFFE у Word).
  if (gap < em * WIDE_GAP_EM && /[-\u00ad\u2010\u2011\ufffe]$/.test(previous.text.replace(/\s+$/, ''))) {
    return false;
  }
  // Огромный разрыв — это поле между колонками таблицы.
  if (gap > em * WIDE_GAP_EM) return true;
  // Иначе граница видна только по левому краю: он повторяется от строки к
  // строке, потому что ячейка начинается на одном месте.
  return isEdge(word.box.left, em, starts);
}

/**
 * Прямоугольники выделения внутри одной строки — по ячейкам.
 *
 * Слова строки идут слева направо; где начинается соседняя ячейка, там
 * следующее слово начинает новый прямоугольник. В обычном тексте разрывов
 * больше кегля не бывает, поэтому строка остаётся одним прямоугольником и
 * выключенная по формату не рассыпается на куски.
 */
function segmentsOf(words: SelectedWord[], starts: number[]): SelectionBox[] {
  const sorted = words.toSorted((a, b) => a.box.left - b.box.left);
  const boxes: SelectionBox[] = [];
  let run: SelectedWord[] = [];
  for (const word of sorted) {
    const previous = run[run.length - 1];
    if (previous && isCellStart(previous, word, starts)) {
      boxes.push(union(run.map((item) => item.box)));
      run = [];
    }
    run.push(word);
  }
  if (run.length > 0) boxes.push(union(run.map((item) => item.box)));
  return boxes;
}

/**
 * Прямоугольники выделения, разложенные по страницам.
 *
 * Рисуем по строке, а не по слову: промежутки между словами внутри строки
 * остаются, поэтому выключенная по формату строка не рассыпается на куски.
 * Внутри строки прямоугольник один на ячейку — так подсветка не перекрывает
 * соседние ячейки таблицы.
 */
export function computeSelectionBoxes(
  selection: Selection | null,
  layers: Map<number, PageTextLayer>,
  elements: Map<number, HTMLElement>,
): Map<number, SelectionBox[]> {
  const result = new Map<number, SelectionBox[]>();
  for (const [page, words] of selectedWords(selection, layers, elements)) {
    const layer = layers.get(page);
    const starts = layer ? groupStarts(layer) : [];
    const byLine = new Map<number, SelectedWord[]>();
    for (const item of words) {
      const list = byLine.get(item.line) ?? [];
      list.push(item);
      byLine.set(item.line, list);
    }
    const boxes: SelectionBox[] = [];
    for (const line of byLine.values()) boxes.push(...segmentsOf(line, starts));
    result.set(page, boxes);
  }
  return result;
}

/**
 * Текст выделения — из слов слоя, а не из буфера браузера.
 *
 * Браузер склеивает соседние элементы без пробелов, а в нашем слое каждое
 * слово — отдельный элемент, и между словами пробелов не оказалось бы. Текст
 * собираем сами: слова строки через пробел, строки — через перевод строки.
 */
export function selectionText(
  selection: Selection | null,
  layers: Map<number, PageTextLayer>,
  elements: Map<number, HTMLElement>,
): string {
  const words = selectedWords(selection, layers, elements);
  const pages: string[] = [];
  for (const page of [...words.keys()].sort((a, b) => a - b)) {
    const byLine = new Map<number, SelectedWord[]>();
    for (const item of words.get(page) ?? []) {
      const list = byLine.get(item.line) ?? [];
      list.push(item);
      byLine.set(item.line, list);
    }
    const lines: string[] = [];
    for (const line of [...byLine.keys()].sort((a, b) => a - b)) {
      lines.push((byLine.get(line) ?? []).map((item) => item.text).join(' '));
    }
    pages.push(lines.join('\n'));
  }
  return pages.join('\n\n');
}

/**
 * Подсветка выделения поверх картинки страницы.
 *
 * Прямоугольники заданы в пунктах страницы, а на экране — в долях листа:
 * так подсветка не пересчитывается при изменении масштаба.
 *
 * Слой лежит **поверх** текстового: браузерная подсветка выключена, но если
 * движок всё же что-то нарисует, собственная подсветка должна быть видна.
 */
export const SelectionOverlay = memo(function SelectionOverlay({
  layer,
  boxes,
}: {
  layer: PageTextLayer;
  boxes: SelectionBox[] | undefined;
}) {
  if (!boxes || boxes.length === 0) return null;
  const width = Math.max(layer.widthPt, 1);
  const height = Math.max(layer.heightPt, 1);
  return (
    <div className="pointer-events-none absolute inset-0 z-[2]" aria-hidden="true">
      {boxes.map((box, index) => (
        <div
          key={index}
          className="mp-selection absolute"
          style={{
            left: `${(box.left / width) * 100}%`,
            top: `${(box.top / height) * 100}%`,
            width: `${(box.width / width) * 100}%`,
            height: `${(box.height / height) * 100}%`,
          }}
        />
      ))}
    </div>
  );
});
