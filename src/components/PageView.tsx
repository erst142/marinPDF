/**
 * Область просмотра: непрерывная лента страниц, жесты трекпада, выделение
 * текста и разметка.
 *
 * ## Почему страницы — картинки, а не canvas с разбором PDF
 *
 * Рисует PDFium в ядре. Тащить в интерфейс браузерный движок PDF значило бы
 * держать два независимых рендерера и объяснять пользователю, почему на экране
 * и в печати получается по-разному.
 *
 * ## Как картинка попадает на экран
 *
 * Обычным `<img src="pdfpage://…">`. Своего кэша картинок здесь нет вовсе —
 * и это главное отличие от прежней версии.
 *
 * Раньше просмотрщик просил у ядра команду `render_page`, получал PNG
 * base64-строкой через IPC и держал два десятка таких строк в `Map`. Лист A4
 * в 300 dpi — это мегабайты PNG, на треть больше в base64 и вдвое от base64 в
 * куче браузера (строки там в UTF-16). Плюс разбор этой строки на каждую
 * страницу — прямо в потоке, который рисует прокрутку.
 *
 * Теперь адрес страницы содержит и пропуск к документу, и разрешение
 * (`api/pages.ts`), а всё остальное делает браузер: качает, раскладывает по
 * памяти, кэширует и вытесняет. Отсюда два следствия, на которых держится
 * плавность:
 *
 *  — при изменении масштаба меняется **адрес**, а старую картинку браузер
 *    продолжает рисовать, пока не придёт новая. Ни мигания, ни своего «запаса
 *    последней картинки» больше не нужно;
 *  — правка «на месте» меняет пропуск, то есть снова адрес. Показать
 *    состояние до правки браузеру неоткуда.
 *
 * ## Как устроены жесты
 *
 * Тачпад Windows приходит в браузер обычными событиями `wheel`:
 *  — щипок даёт `wheel` с `ctrlKey: true` и дробным `deltaY`;
 *  — панорамирование двумя пальцами — обычный `wheel` с `deltaX`/`deltaY`.
 *
 * Панорамирование мы не перехватываем вовсе: контейнер прокручивается сам, и
 * это самый плавный вариант из возможных. А вот щипок нужно перехватить —
 * иначе WebView2 отмасштабирует **всё окно** вместе с лентой и панелями.
 *
 * **Грабля, из-за которой это обычно не работает.** React с 17-й версии вешает
 * `wheel` на корневой контейнер в пассивном режиме, и `preventDefault` внутри
 * `onWheel` молча игнорируется. Поэтому слушатель ставится вручную с
 * `{ passive: false }` — иначе зум окна не остановить.
 *
 * Второй уровень — настройка `zoomHotkeysEnabled: false` в `tauri.conf.json`:
 * `wry` выставляет по ней сразу и `IsZoomControlEnabled`, и
 * `IsPinchZoomEnabled`, так что собственный зум WebView2 выключен. Ключа
 * `--disable-pinch` там больше нет: он гасил не зум, а обработку жеста —
 * вместе с событиями, которые мы здесь и ловим. Подробности в `lib.rs`.
 *
 * ## Масштаб к точке курсора
 *
 * Точка под пальцем обязана остаться на месте — иначе документ «убегает».
 * Отсюда пересчёт прокрутки: `scroll' = (scroll + cursor) · k − cursor`,
 * где `k` — отношение нового масштаба к старому.
 *
 * ## Про два разрешения
 *
 * Перерисовывать страницу в ядре на каждое движение пальца нельзя — это сотни
 * запросов в секунду. Поэтому масштаб применяется мгновенно к уже готовой
 * картинке средствами CSS, а перерисовка в новом разрешении запускается с
 * задержкой, когда жест закончился.
 */

import clsx from 'clsx';
import {
  Copy,
  ExternalLink,
  Eye,
  FileText,
  Highlighter,
  ImagePlus,
  Info,
  Languages,
  Link2,
  Link2Off,
  Maximize,
  MessageSquarePlus,
  Square,
  ZoomIn,
  ZoomOut,
} from 'lucide-react';
import {
  memo,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useReducer,
  useRef,
  useState,
} from 'react';

import * as api from '../api/client';
import { fetchSnapshot, fetchTextLayer, pageUrl, regionUrl } from '../api/pages';
import { SharpLayer } from './SharpLayer';
import { SwapImage } from './SwapImage';
import { isListKey, isTypingTarget, letterOf, SIGNALS } from '../app/hotkeys';
import { pointerCursor } from '../app/cursors';
import { copyText } from '../app/desktop';
import { LANGUAGES } from '../app/languages';
import { scientificModeOn } from '../app/modes';
import { useMarkup, type MarkupItem, type MarkupPoint, type MarkupRect } from '../app/markup';
import { useSettings } from '../app/settings';
import { useStore, type OpenDocument } from '../app/store';
import {
  clampZoom,
  isTransparent,
  noteFontCss,
  useDevicePixelRatio,
  useView,
  type CropDraft,
  type PointerTool,
  type ViewRotation,
} from '../app/view';
import { ContextMenu, FloatingCard, type MenuAction, type MenuPosition } from './ContextMenu';
import { CrossrefPreview } from './CrossrefPreview';
import { EditorLayer } from './EditorLayer';
import { FormOverlay } from './FormOverlay';
import { ReviewLayer } from './ReviewLayer';
import {
  computeSelectionBoxes,
  selectionText,
  SelectionOverlay,
  type SelectionBox,
} from './TextSelection';
import { TranslatePopover } from './TranslatePopover';
import { isComposingEvent } from './ui';
import type {
  BoxRect,
  GlossaryEntry,
  HeadingBox,
  LinkTarget,
  MentionBox,
  PageColumnBox,
  PageLinkBox,
  PageTextLayer,
  QrCodeHit,
  RedactionHit,
  SearchHit,
  TableCellRef,
  TextWordBox,
} from '../api/types';
import { useLang } from '../lang/react';
import { t as translate } from '../lang/core';

/** Пункт PDF в пикселях экрана при стопроцентном масштабе. */
const PT_TO_PX = 96 / 72;
/** Просвет между страницами. */
const GAP = 18;
/**
 * Отступ сверху при переходе к найденному месту, в пикселях.
 *
 * Найденное место показывается не впритык к верхнему краю окна: над ним
 * должно остаться немного страницы, иначе строка, на которую перешли,
 * оказывается обрезанной сверху и её не прочесть.
 */
const SEARCH_MARGIN = 72;
/** Сколько экранов подгружать сверх видимого — чтобы листание не мигало. */
const OVERSCAN = 1.2;

/**
 * Фильтр ночного режима.
 *
 * Инверсия сама по себе выворачивала бы и оттенки, поэтому следом идёт поворот
 * оттенка на 180°: цвета возвращаются к своим, а светлый фон становится тёмным.
 */
const NIGHT_FILTER = 'invert(0.92) hue-rotate(180deg)';

/** Пустая разметка страницы: один массив на все страницы без штрихов. */
const EMPTY_MARKUP: MarkupItem[] = [];

/** Пустые QR-коды: страница без кодов — тот же массив на все такие страницы. */
const EMPTY_QR: QrCodeHit[] = [];

/** Пустые упоминания: страница без них — тот же массив на все такие страницы. */
const EMPTY_MENTIONS: MentionBox[] = [];

/**
 * Задержка превью по наведению, в миллисекундах.
 *
 * Столько же, сколько у PDF Scholar: меньше — карточка выскакивает при
 * каждом проходе мыши, больше — не успевает открыться, когда человек уже
 * ткнул в ссылку.
 */
const HOVER_PREVIEW_DELAY = 450;

/**
 * Сокращение ли это?
 *
 * Правило то же, что в ядре: в слове идут подряд хотя бы две заглавные
 * буквы, длина — от двух до двенадцати знаков. Так отсеиваются обычные слова
 * с заглавной буквы, но остаются `CKD`, `eGFR`, `SGLT2i`.
 */
function isAbbreviation(word: string): boolean {
  const trimmed = word.trim();
  if (trimmed.length < 2 || trimmed.length > 12) return false;
  if (!/[^\W\d_]/u.test(trimmed)) return false;
  let run = 0;
  let best = 0;
  for (const ch of trimmed) {
    if (ch === ch.toUpperCase() && ch !== ch.toLowerCase()) {
      run += 1;
      best = Math.max(best, run);
    } else {
      run = 0;
    }
  }
  return best >= 2;
}


/**
 * Экранная точка → точка на листе, в пунктах.
 *
 * Поворот вида меняет геометрию листа: после поворота «левый верхний угол»
 * указывает в другую сторону, и простое вычитание из него отдало бы не то
 * место. Поэтому считаем от центра — поворот идёт вокруг него, и центр остаётся
 * на месте при любом угле.
 *
 * `width` и `height` — размеры листа **без поворота**, в пикселях; `scale` —
 * сколько пикселей в одном пункте.
 */
function sheetPoint(
  rect: DOMRect,
  clientX: number,
  clientY: number,
  width: number,
  height: number,
  scale: number,
  rotation: ViewRotation,
): MarkupPoint {
  const cx = rect.left + rect.width / 2;
  const cy = rect.top + rect.height / 2;
  const dx = clientX - cx;
  const dy = clientY - cy;
  let x: number;
  let y: number;
  switch (rotation) {
    case 90:
      x = width / 2 + dy;
      y = height / 2 - dx;
      break;
    case 180:
      x = width / 2 - dx;
      y = height / 2 - dy;
      break;
    case 270:
      x = width / 2 - dy;
      y = height / 2 + dx;
      break;
    default:
      x = width / 2 + dx;
      y = height / 2 + dy;
  }
  return { x: x / scale, y: y / scale };
}

interface PageBox {
  number: number;
  /** Положение в ленте, пиксели: левый верхний угол места, которое занимает лист. */
  top: number;
  left: number;
  width: number;
  height: number;
  widthPt: number;
  heightPt: number;
  /** Поворот страницы из файла: 0, 90, 180, 270. */
  rotation: number;
  /**
   * Размер места листа в ленте.
   *
   * При повороте вида стороны меняются местами, и место под лист становится
   * другим: сам лист встаёт в него повёрнутым, а занимать он должен столько
   * же, сколько занимает на экране.
   */
  slotWidth: number;
  slotHeight: number;
}

interface Layout {
  boxes: PageBox[];
  totalHeight: number;
  totalWidth: number;
}

/**
 * Размер места, которое занимает лист при повороте вида.
 *
 * На четверти оборота стороны меняются местами: повёрнутый на 90° лист выше
 * становится шире, чем был. Это размер **на экране**; сам лист внутри места
 * поворачивается и остаётся прежнего размера.
 */
function slotSize(
  width: number,
  height: number,
  rotation: ViewRotation,
): { width: number; height: number } {
  return rotation === 90 || rotation === 270
    ? { width: height, height: width }
    : { width, height };
}

function buildLayout(
  doc: OpenDocument,
  zoom: number,
  mode: 'continuous' | 'single' | 'spread',
  currentPage: number,
  viewRotation: ViewRotation,
): Layout {
  const geometry = doc.info?.pages ?? [];
  const scale = zoom * PT_TO_PX;

  // Одиночный режим — та же лента, только из одной страницы. Отдельная ветка
  // отрисовки для него не нужна.
  const source =
    mode === 'single'
      ? geometry.filter((page) => page.number === currentPage)
      : geometry;

  const perRow = mode === 'spread' ? 2 : 1;
  const rows: (typeof geometry)[] = [];
  for (let index = 0; index < source.length; index += perRow) {
    rows.push(source.slice(index, index + perRow));
  }

  // Место листа считается по повёрнутым сторонам: иначе соседние листы
  // налезали бы друг на друга, а лента — обрезалась.
  const slotOf = (page: (typeof geometry)[number]) =>
    slotSize(page.widthPt * scale, page.heightPt * scale, viewRotation);

  // Ширина ленты — по самому широкому ряду: узкие страницы центрируются
  // внутри неё, и документ не прыгает влево-вправо при листании.
  const totalWidth = rows.reduce((widest, row) => {
    const width =
      row.reduce((sum, page) => sum + slotOf(page).width, 0) + GAP * (row.length - 1);
    return Math.max(widest, width);
  }, 0);

  const boxes: PageBox[] = [];
  let top = GAP;
  for (const row of rows) {
    const rowWidth =
      row.reduce((sum, page) => sum + slotOf(page).width, 0) + GAP * (row.length - 1);
    const rowHeight = row.reduce(
      (tallest, page) => Math.max(tallest, slotOf(page).height),
      0,
    );
    let left = (totalWidth - rowWidth) / 2;
    for (const page of row) {
      const width = page.widthPt * scale;
      const height = page.heightPt * scale;
      const slot = slotOf(page);
      boxes.push({
        number: page.number,
        top,
        left,
        width,
        height,
        widthPt: page.widthPt,
        heightPt: page.heightPt,
        rotation: page.rotation,
        slotWidth: slot.width,
        slotHeight: slot.height,
      });
      left += slot.width + GAP;
    }
    top += rowHeight + GAP;
  }

  return { boxes, totalHeight: top, totalWidth };
}

/** Лист под точкой ленты, а если точка в промежутке — ближайший к ней. */
function nearestBox(boxes: PageBox[], x: number, y: number): PageBox | null {
  let best: PageBox | null = null;
  let bestDistance = Infinity;
  for (const box of boxes) {
    // Место листа, а не сам лист: повёрнутый лист занимает в ленте другое
    // место, и искать страницу надо именно по нему.
    const dx = Math.max(box.left - x, 0, x - (box.left + box.slotWidth));
    const dy = Math.max(box.top - y, 0, y - (box.top + box.slotHeight));
    const distance = dx * dx + dy * dy;
    if (distance < bestDistance) {
      best = box;
      bestDistance = distance;
    }
  }
  return best;
}

/**
 * Лист, у которого стоит верх окна просмотра, и точка на нём.
 *
 * Точка — в пунктах, а не в пикселях: масштаб меняется, и пиксельное
 * смещение после его смены указывало бы совсем другое место.
 *
 * Если верх окна попал в промежуток между листами, берётся следующий лист:
 * возвращаться к нему и надо — человек видел его сверху.
 */
function anchorAt(boxes: PageBox[], scrollTop: number): { page: number; offsetPt: number } | null {
  if (boxes.length === 0) return null;
  let box = boxes[0];
  for (const candidate of boxes) {
    box = candidate;
    if (candidate.top + candidate.height > scrollTop) break;
  }
  const offsetPt = ((scrollTop - box.top) / Math.max(box.height, 1)) * box.heightPt;
  return { page: box.number, offsetPt: Math.max(0, offsetPt) };
}

/** Сколько масштаб должен простоять, чтобы картинки перерисовались под него. */
const DPI_SETTLE_MS = 180;

/**
 * Разрешение растеризации под текущий масштаб.
 *
 * Картинка обязана совпадать с рамкой пиксель в пиксель: растр, который
 * больше или меньше рамки, браузер подгоняет под неё сам, и текст мылится.
 * Ужатая или растянутая браузером картинка не резче, а мутнее картинки по
 * размеру.
 *
 * Множитель — `devicePixelRatio`: при масштабе Windows 125 % рамка в 100 точек
 * CSS занимает 125 точек экрана, и картинку в 100 браузер растягивал бы.
 *
 * Масштаб **не округляется**. Раньше он прижимался к восьмой доле своей
 * октавы (1/16 между 50 и 100 %, 1/8 между 100 и 200 %): адресов выходило
 * мало, но картинка отличалась от рамки на проценты — при подгонке по ширине
 * (73 %) на 2,7 %, на промежуточных ступенях и того больше. Этих процентов
 * хватало, чтобы текст мылился ровно при уменьшении, а сетка проходила
 * только через 50, 75, 100, 125, 150, 200 % — на всех прочих масштабах
 * мылился всегда.
 *
 * Лишние растеризации отсекает пауза `DPI_SETTLE_MS`: во время жеста адрес
 * не меняется вовсе, а после него лист рисуется ровно под тот масштаб, на
 * котором просмотрщик остановился. Растеризация не бесплатна даже с
 * очередью: лист A4 в 300 dpi считается и упаковывается около сотни
 * миллисекунд.
 *
 * Пол — 24 dpi, как у ядра (`pageproto::parse`). Потолок 300 dpi: выше
 * страница считается секундами и занимает сотни мегабайт; там картинку
 * растягивает CSS.
 */
const MIN_PAGE_DPI = 24;
const MAX_PAGE_DPI = 300;

function dpiFor(zoom: number, ratio: number): number {
  return Math.min(MAX_PAGE_DPI, Math.max(MIN_PAGE_DPI, Math.round(96 * zoom * ratio)));
}

// ---------------------------------------------------------------------------
// Видимая область с экрашным разрешением
// ---------------------------------------------------------------------------

/**
 * Потолок разрешения видимой области.
 *
 * Две тысячи четыреста точек на дюйм — это «по пикселю на экранный пиксель»
 * при зуме двадцать пять процентов на обычном экране. Дальше глаз разницы
 * не видит, а картинка растёт квадратом: область величиной с окно при таком
 * разрешении — это уже десятки мегапикселей.
 */
const MAX_SHARP_DPI = 2400;

/**
 * Запас области за пределы окна — доля окна.
 *
 * Область рисуется не под окно, а с запасом: при прокрутке запас ещё не
 * кончился, и картинку перерисовывать незачем. Доли окна хватает на
 * несколько экранов прокрутки, а область всё равно не выходит за полторы
 * страницы.
 */
const SHARP_MARGIN = 0.25;

/** Разрешение видимой области: по пикселю картинки на экранный пиксель. */
function sharpDpiFor(zoom: number, ratio: number): number {
  return Math.min(MAX_SHARP_DPI, Math.max(MIN_PAGE_DPI, Math.round(96 * zoom * ratio)));
}

/**
 * Часть страницы, попавшая в окно, — в пунктах страницы.
 *
 * `null` — страница в окно не попала.
 */
function visibleRegion(
  box: PageBox,
  viewport: { left: number; top: number; width: number; height: number },
  scale: number,
): BoxRect | null {
  const x1 = Math.max(viewport.left, box.left);
  const y1 = Math.max(viewport.top, box.top);
  const x2 = Math.min(viewport.left + viewport.width, box.left + box.width);
  const y2 = Math.min(viewport.top + viewport.height, box.top + box.height);
  if (x2 <= x1 || y2 <= y1) return null;
  return {
    x: (x1 - box.left) / scale,
    y: (y1 - box.top) / scale,
    width: (x2 - x1) / scale,
    height: (y2 - y1) / scale,
  };
}

/** Область с запасом, обрезанная по листу. */
function expandRegion(
  region: BoxRect,
  marginX: number,
  marginY: number,
  box: PageBox,
): BoxRect {
  const left = Math.max(0, Math.floor(region.x - marginX));
  const top = Math.max(0, Math.floor(region.y - marginY));
  const right = Math.min(box.widthPt, Math.ceil(region.x + region.width + marginX));
  const bottom = Math.min(box.heightPt, Math.ceil(region.y + region.height + marginY));
  return { x: left, y: top, width: right - left, height: bottom - top };
}

/** Покрывает ли нарисованная область ту, что сейчас в окне. */
function regionCovers(region: BoxRect, inner: BoxRect): boolean {
  // Допуск в пункт: границы считаются по разным величинам, и без него
  // область перерисовывалась бы на каждом крошечном сдвиге прокрутки.
  const slack = 1;
  return (
    region.x <= inner.x + slack &&
    region.y <= inner.y + slack &&
    region.x + region.width >= inner.x + inner.width - slack &&
    region.y + region.height >= inner.y + inner.height - slack
  );
}

/** Те же области — значит, перерисовывать нечего. */
function sameRegions(left: Map<number, BoxRect>, right: Map<number, BoxRect>): boolean {
  if (left.size !== right.size) return false;
  for (const [page, rect] of left) {
    const other = right.get(page);
    if (!other) return false;
    if (
      other.x !== rect.x ||
      other.y !== rect.y ||
      other.width !== rect.width ||
      other.height !== rect.height
    ) {
      return false;
    }
  }
  return true;
}

// ---------------------------------------------------------------------------
// Слой разметки
// ---------------------------------------------------------------------------

/**
 * Минимальная толщина линии, в пунктах.
 *
 * Та же планка, что в ядре (`ops::annotate`: `item.width.max(0.2)`): линия
 * тоньше в файле не видна, и на экране её тоже быть не должно.
 */
const MIN_STROKE_PT = 0.2;

/**
 * Толщина линии на экране — в пикселях.
 *
 * Ядро обводит фигуру по центру пути, и толщина там в пунктах. На экране
 * должно быть то же самое: иначе фигура на листе и в файле разойдутся, а
 * человек это видит сразу — как только страница перерисуется по записанному
 * файлу.
 */
function strokeWidth(width: number, scale: number): number {
  return Math.max(MIN_STROKE_PT, width) * scale;
}

/** Разметка в пиксельных координатах поверх картинки страницы. */
function MarkupShapes({ items, scale }: { items: MarkupItem[]; scale: number }) {
  return (
    <>
      {items.map((item) => {
        if (item.kind === 'ink') {
          return (
            <svg
              key={item.id}
              className="pointer-events-none absolute inset-0 h-full w-full overflow-visible"
              aria-hidden
            >
              {item.strokes.map((stroke, index) => (
                <polyline
                  key={index}
                  points={stroke.map((p) => `${p.x * scale},${p.y * scale}`).join(' ')}
                  fill="none"
                  stroke={item.color}
                  strokeWidth={strokeWidth(item.width, scale)}
                  strokeLinecap="round"
                  strokeLinejoin="round"
                />
              ))}
            </svg>
          );
        }

        if (item.kind === 'rect' || item.kind === 'ellipse') {
          // Геометрия — как в файле.
          //
          // Ядро рисует фигуру оператором `S`: обводка идёт по центру пути,
          // половина её толщины уходит наружу, половина — внутрь, а заливка
          // лежит на самом прямоугольнике. Раньше здесь стоял `div` с рамкой:
          // рамка в CSS рисуется снаружи содержимого, и фигура на экране
          // выходила на толщину линии шире, чем в файле, а заливка сдвигалась
          // на пол-толщины. Как только страница перерисовывалась по
          // записанному файлу, фигура ещё и уменьшалась на глаз, а край
          // размывался о две несовпавшие копии.
          //
          // SVG рисует обводку по центру пути — ровно как PDF.
          const fill = isTransparent(item.fill) ? 'none' : item.fill;
          const stroke = isTransparent(item.color) ? 'none' : item.color;
          return (
            <svg
              key={item.id}
              className="pointer-events-none absolute inset-0 h-full w-full overflow-visible"
              aria-hidden
            >
              {item.rects.map((rect, index) =>
                item.kind === 'ellipse' ? (
                  <ellipse
                    key={index}
                    cx={rect.left * scale + (rect.width * scale) / 2}
                    cy={rect.top * scale + (rect.height * scale) / 2}
                    rx={(rect.width * scale) / 2}
                    ry={(rect.height * scale) / 2}
                    fill={fill}
                    stroke={stroke}
                    strokeWidth={strokeWidth(item.width, scale)}
                    strokeLinejoin="round"
                  />
                ) : (
                  <rect
                    key={index}
                    x={rect.left * scale}
                    y={rect.top * scale}
                    width={rect.width * scale}
                    height={rect.height * scale}
                    fill={fill}
                    stroke={stroke}
                    strokeWidth={strokeWidth(item.width, scale)}
                  />
                ),
              )}
            </svg>
          );
        }

        return (
          <div key={item.id}>
            {item.rects.map((rect, index) => (
              <div
                key={index}
                className="pointer-events-none absolute"
                style={{
                  left: rect.left * scale,
                  top: rect.top * scale,
                  width: rect.width * scale,
                  height: rect.height * scale,
                  background: isTransparent(item.color) ? 'transparent' : item.color,
                  // Значения прозрачности повторяют `ops::annotate::alpha_for`.
                  // Расхождение здесь означало бы, что на экране одно, а в
                  // файле после записи другое. Заметка без подложки рисуется
                  // без полупрозрачности вовсе: гасить нечего, а текст должен
                  // остаться плотным.
                  opacity:
                    item.kind === 'highlight'
                      ? 0.38
                      : item.kind === 'note'
                        ? isTransparent(item.color)
                          ? 1
                          : 0.92
                        : 1,
                  borderRadius: item.kind === 'note' ? 4 : 0,
                }}
              >
                {item.kind === 'note' && item.text && (
                  <span
                    className="block overflow-hidden whitespace-pre-wrap"
                    style={{
                      fontSize: Math.max(6, (item.fontSize ?? 11) * scale),
                      color: item.textColor ?? '#111827',
                      fontFamily: noteFontCss(item.fontFamily),
                      fontWeight: item.fontFamily?.includes('bold') ? 700 : 400,
                      fontStyle: item.fontFamily?.includes('italic') ? 'italic' : 'normal',
                      textAlign: item.align ?? 'left',
                      lineHeight: item.lineHeight ?? 1.25,
                      // Те же поля, что отбивает ядро (`size * 0.35`), — иначе
                      // текст на экране и в файле встанет по-разному.
                      padding: (item.fontSize ?? 11) * 0.35 * scale,
                    }}
                  >
                    {item.text}
                  </span>
                )}
              </div>
            ))}
          </div>
        );
      })}
    </>
  );
}

// ---------------------------------------------------------------------------
// Текстовый слой
// ---------------------------------------------------------------------------

/**
 * Шрифт, которым набирается невидимый текст.
 *
 * Своими шрифтами набран документ, и у нас их нет. Любая замена даёт другую
 * ширину — поэтому строка не подбирается по шрифту, а растягивается до нужной
 * ширины преобразованием. Важно лишь, чтобы шрифт был всегда один и тот же:
 * тогда замер можно кэшировать.
 */
const LAYER_FONT = "'Segoe UI', Arial, sans-serif";

/**
 * Канвас для замера строк.
 *
 * Замер идёт через `measureText`, а не через размеры элемента на странице, и
 * это принципиально. Замер по элементу требует вставить его в документ, снять
 * преобразование, прочитать ширину и вернуть преобразование обратно — то есть
 * дважды пересчитать вёрстку. Раньше так и было, на каждую строку и на каждое
 * изменение масштаба; во время выделения это сбрасывало положение курсора, и
 * выделение прыгало. Канвас же ничего не трогает.
 */
let gauge: CanvasRenderingContext2D | null | undefined;

/** Отношение «нужная ширина / естественная» по словам. Ключ — текст и кегль. */
const widthRatios = new Map<string, number>();

/**
 * Во сколько раз сжать слово по горизонтали.
 *
 * Величина не зависит от масштаба: и нужная ширина, и естественная растут при
 * увеличении одинаково. Поэтому замер делается один раз на слово, а зум
 * меняет только одну переменную CSS на всю страницу.
 *
 * Замер идёт по **кеглю** слова, а не по рамке: рамка выше кегля (в ней и
 * выносные элементы), и слово, набранное по ней, оказалось бы на треть ниже
 * настоящего, а по горизонтали — на треть уже.
 */
function wordRatio(word: TextWordBox): number {
  const key = `${word.fontSize.toFixed(2)}|${word.text}`;
  const known = widthRatios.get(key);
  if (known !== undefined) return known;

  if (gauge === undefined) gauge = document.createElement('canvas').getContext('2d');
  if (!gauge || word.width <= 0) return 1;

  gauge.font = `${Math.max(1, word.fontSize)}px ${LAYER_FONT}`;
  const natural = gauge.measureText(word.text).width;
  const ratio = natural > 0.01 ? word.width / natural : 1;
  // Кэш общий на всё приложение: одни и те же слова встречаются на соседних
  // страницах (колонтитулы, нумерация), а очистка по документу тут не нужна —
  // ключ включает и текст, и кегль.
  if (widthRatios.size > 4000) widthRatios.clear();
  widthRatios.set(key, ratio);
  return ratio;
}

/**
 * Колонка под точкой; в межколоннике — ближайшая из двух.
 *
 * Точка задана в пунктах от левого края страницы. Попадание внутрь колонки
 * не требует ничего: сверяем с её краями. А вот щелчок по межколоннику
 * (он и есть самый удобный) берёт ближайшую — иначе подгонка не сработала
 * бы там, где её ждут.
 *
 * Высота тоже важна: рамка полосы во всю ширину (заголовок, колонтитул)
 * накрывает межколонник по горизонтали, но по вертикали там ничего нет. Без
 * проверки высоты подгонка вставала бы по ширине всей страницы.
 */
function columnAt(columns: PageColumnBox[], x: number, y?: number): number {
  let best = -1;
  let bestScore = Infinity;
  let bestWidth = Infinity;
  columns.forEach((column, index) => {
    const right = column.left + column.width;
    const distance = x < column.left ? column.left - x : x > right ? x - right : 0;
    // Рамка, в которую точка попала по вертикали, важнее любой близкой:
    // остальные относятся к другой полосе страницы.
    const inBand =
      y === undefined || (y >= column.top - 1 && y <= column.top + column.height + 1);
    const score = (inBand ? 0 : 1e6) + distance;
    // Из нескольких рамок, подержавших точку, берём самую узкую: широкая
    // рамка — это полоса во всю ширину, а колонка внутри неё уже.
    if (
      best < 0 ||
      score < bestScore - 0.01 ||
      (Math.abs(score - bestScore) < 0.01 && column.width < bestWidth)
    ) {
      best = index;
      bestScore = score;
      bestWidth = column.width;
    }
  });
  return best;
}

/**
 * Группа слов слоя: подряд идущие слова одной ячейки таблицы.
 *
 * Ячейка становится контейнером и занимает всю ячейку — вместе с пустым
 * полем под текстом. По нему видно, где ячейка кончилась: выделение в пустом
 * поле не должно проваливаться в строку под ней (см. `TextSelection`).
 */
interface WordGroup {
  /** Ячейка таблицы — пусто, если слова не в таблице. */
  cell: TableCellRef | null;
  /** Слова группы: номер строки слоя, номер слова в строке и само слово. */
  words: { line: number; word: number; box: TextWordBox }[];
}

/** Та же ли ячейка у двух групп. */
function sameCell(a: TableCellRef | null, b: TableCellRef | null): boolean {
  if (!a || !b) return a === b;
  return a.tableId === b.tableId && a.row === b.row && a.col === b.col;
}

/**
 * Группы слов слоя: ячейки таблицы и всё остальное.
 *
 * Слова одной ячейки идут подряд — так их отдаёт ядро: ячейка читается
 * построчно, и слова её строк не разбегаются по строкам соседних столбцов.
 */
function groupWords(layer: PageTextLayer): WordGroup[] {
  const groups: WordGroup[] = [];
  layer.lines.forEach((line, lineIndex) => {
    line.words.forEach((box, wordIndex) => {
      const cell = box.tableCell ?? null;
      const last = groups[groups.length - 1];
      if (last && sameCell(last.cell, cell)) {
        last.words.push({ line: lineIndex, word: wordIndex, box });
        return;
      }
      groups.push({ cell, words: [{ line: lineIndex, word: wordIndex, box }] });
    });
  });
  return groups;
}

/**
 * Прозрачный текст поверх картинки страницы: одно слово — один элемент.
 *
 * ## Почему по словам, а не по строкам
 *
 * Элементом слоя раньше была строка целиком: браузер раскладывал её
 * пропорционально, а мы растягивали результат по ширине строки. На статье
 * это незаметно — слова в строке стоят рядом. В бланке с таблицей ячейки
 * стоят на странице в далёких друг от друга местах, и браузер разложил слова
 * строки по ширине равномерно: мышь над ячейкой «Фамилия» попадала в
 * соседнюю, и выделение брало чужой текст.
 *
 * Слово — единица геометрии: у него своя рамка из файла, и браузер выбирает
 * именно то слово, под которым стоит курсор. Порядок элементов в слое
 * остаётся потоком текста, поэтому копирование и выделение через колонку
 * идут так же, как прежде.
 *
 * Положение задано в долях страницы, а кегль — через переменную `--pv-scale`.
 * Значит, при изменении масштаба ни один элемент слоя не переписывается:
 * меняется одно число на контейнере. Это и быстрее, и, что важнее, не сбивает
 * начатое выделение.
 */
const TextLayer = memo(function TextLayer({
  layer,
  selectable,
}: {
  layer: PageTextLayer;
  selectable: boolean;
}) {
  const pageWidth = Math.max(layer.widthPt, 1);
  const pageHeight = Math.max(layer.heightPt, 1);
  /**
   * Слово слоя.
   *
   * В контейнере ячейки слово стоит по координатам ячейки, а не листа: иначе
   * оно уехало бы за её пределы.
   */
  const wordNode = (
    item: { line: number; word: number; box: TextWordBox },
    origin?: { left: number; top: number; width: number; height: number },
  ) => {
    const { box } = item;
    const left = origin
      ? ((box.left - origin.left) / origin.width) * 100
      : (box.left / pageWidth) * 100;
    const top = origin
      ? ((box.top - origin.top) / origin.height) * 100
      : (box.top / pageHeight) * 100;
    return (
      <span
        key={`${item.line}:${item.word}`}
        // Номер строки и слова: по ним выделение находит в разборе
        // страницы рамку слова и рисует прямоугольник по ней.
        data-line={item.line}
        data-word={item.word}
        style={{
          left: `${left}%`,
          top: `${top}%`,
          fontSize: `calc(var(--pv-scale) * ${Math.max(1, box.fontSize)}px)`,
          // Рамка слова — из файла: по ней курсор попадает в то самое
          // слово, а не в соседнее.
          height: `calc(var(--pv-scale) * ${box.height}px)`,
          fontFamily: LAYER_FONT,
          '--scale-x': wordRatio(box),
        } as React.CSSProperties}
      >
        {box.text}
      </span>
    );
  };
  return (
    <div
      className={clsx('text-layer', selectable ? 'pointer-events-auto' : 'pointer-events-none')}
      // Метка выделения — приём pdf.js: пока кнопка нажата, замыкающий блок
      // растягивается на весь слой и не даёт выделению «убежать» в соседние
      // страницы, когда курсор ушёл за последнюю строку.
      onPointerDown={(event) => event.currentTarget.classList.add('selecting')}
    >
      {groupWords(layer).map((group, index) => {
        // Слова вне таблицы остаются прямыми потомками слоя: обёртка сдвинула
        // бы их относительно листа.
        if (!group.cell) {
          return group.words.map((item) => wordNode(item));
        }
        const cell = group.cell;
        const origin = {
          left: cell.bbox.left,
          top: cell.bbox.top,
          width: Math.max(cell.bbox.width, 1),
          height: Math.max(cell.bbox.height, 1),
        };
        return (
          <span
            key={`ячейка-${cell.tableId}-${cell.row}-${cell.col}-${index}` /* lang-allow: ключ элемента списка в React */}
            className="pdf-table-cell"
            data-cell={`${cell.tableId}:${cell.row}:${cell.col}`}
            style={{
              left: `${(origin.left / pageWidth) * 100}%`,
              top: `${(origin.top / pageHeight) * 100}%`,
              width: `${(origin.width / pageWidth) * 100}%`,
              height: `${(origin.height / pageHeight) * 100}%`,
            }}
          >
            {group.words.map((item) => wordNode(item, origin))}
          </span>
        );
      })}
      <div className="end-of-content" />
    </div>
  );
});
// ---------------------------------------------------------------------------
// Ссылки
// ---------------------------------------------------------------------------

/** Что написать во всплывающей подсказке ссылки. */
function linkCaption(target: LinkTarget): string {
  if (target.kind === 'page') return translate('viewer.goToPage', { page: target.page });
  return target.uri.startsWith('mailto:') ? translate('viewer.writeTo', { address: target.uri.slice(7) }) : target.uri;
}

/**
 * Подсветка найденного текста.
 *
 * Рамки приходят из ядра: поиск идёт по тексту страницы и знает, где слово
 * напечатано. Поэтому подсветка ложится на буквы, а не рядом с ними.
 *
 * Слой **не перехватывает мышь** — указатель должен остаться в текстовом
 * слое, иначе выделение текста перестаёт работать. И лежит он под текстом:
 * в текстовом слое буквы прозрачные, и подсветка видна сквозь них.
 */
const SearchLayer = memo(function SearchLayer({
  hits,
  active,
  widthPt,
  heightPt,
}: {
  hits: SearchHit[];
  /** Номер текущего совпадения на этой странице; `-1` — текущего нет. */
  active: number;
  widthPt: number;
  heightPt: number;
}) {
  if (hits.length === 0) return null;
  const width = Math.max(widthPt, 1);
  const height = Math.max(heightPt, 1);
  return (
    <div className="pointer-events-none absolute inset-0 z-[1]" aria-hidden="true">
      {hits.map((hit, index) =>
        hit.rects.map((rect, part) => (
          <div
            key={`${index}:${part}`}
            className={clsx(
              'mp-search absolute rounded-[2px]',
              index === active && 'mp-search-current',
            )}
            style={{
              left: `${(rect.left / width) * 100}%`,
              top: `${(rect.top / height) * 100}%`,
              width: `${(rect.width / width) * 100}%`,
              height: `${(rect.height / height) * 100}%`,
            }}
          />
        )),
      )}
    </div>
  );
});

/**
 * Находки скрытия данных: что предпросмотр нашёл под удаление.
 *
 * Рамки приходят из ядра — там же, где ищется текст, — поэтому подсветка
 * ложится на напечатанное, а не рядом с ним.
 *
 * Слой **не перехватывает мышь**: указатель должен остаться в текстовом
 * слое, иначе выделение текста перестаёт работать. И лежит он под текстом:
 * в текстовом слое буквы прозрачные, и подсветка видна сквозь них.
 */
const RedactionLayer = memo(function RedactionLayer({
  hits,
  widthPt,
  heightPt,
}: {
  hits: RedactionHit[];
  widthPt: number;
  heightPt: number;
}) {
  const width = Math.max(widthPt, 1);
  const height = Math.max(heightPt, 1);
  return (
    <div className="pointer-events-none absolute inset-0 z-[1]" aria-hidden="true">
      {hits.map((hit, index) =>
        hit.display ? (
          <div
            key={index}
            className="mp-redaction absolute rounded-[2px]"
            style={{
              left: `${(hit.display.left / width) * 100}%`,
              top: `${(hit.display.top / height) * 100}%`,
              width: `${(hit.display.width / width) * 100}%`,
              height: `${(hit.display.height / height) * 100}%`,
            }}
          />
        ) : null,
      )}
    </div>
  );
});

/**
 * Прозрачные кнопки поверх ссылок страницы.
 *
 * Лежат выше текстового слоя (`z-index: 3` против `2`): иначе щелчок по
 * ссылке начинал бы выделение текста под ней, а до ссылки не доходил. Цена —
 * выделение нельзя начать прямо на адресе; так же ведут себя и другие
 * читалки.
 *
 * Когда выбран инструмент «Ссылка», рамки видны все — чтобы человек не ставил
 * вторую ссылку поверх уже существующей, не зная о ней.
 *
 * Рамка под курсором приходит пропом, а не через `:hover`: в большинстве
 * инструментов слой мышь не перехватывает (иначе пропадало бы выделение
 * текста и рисование), и псевдокласс там не сработал бы вовсе. Попадание
 * считает сам лист — тем же способом, что и для упоминаний.
 */
const LinkLayer = memo(function LinkLayer({
  layer,
  interactive,
  outlined,
  hovered,
  onFollow,
}: {
  layer: PageTextLayer;
  interactive: boolean;
  outlined: boolean;
  /** Индекс ссылки под курсором; `null` — под курсором ссылки нет. */
  hovered: number | null;
  onFollow: (link: PageLinkBox) => void;
}) {
  if (layer.links.length === 0) return null;
  return (
    <div className="pointer-events-none absolute inset-0" style={{ zIndex: 3 }}>
      {layer.links.map((link, index) => {
        const active = hovered === index;
        return (
          <span
            key={index}
            role="link"
            data-link={index}
            data-link-page={layer.page}
            title={linkCaption(link.target)}
            // Рука тянет ленту по `pointerdown` на области — у ссылки жест свой.
            onPointerDown={(event) => event.stopPropagation()}
            onClick={(event) => {
              event.stopPropagation();
              onFollow(link);
            }}
            className={clsx(
              'absolute rounded-[2px] transition-colors',
              interactive ? 'pointer-events-auto cursor-pointer' : 'pointer-events-none',
              // Ссылка под курсором: сплошная рамка и лёгкая подложка.
              active && 'bg-accent/10 outline outline-1 outline-accent',
              outlined && !active && 'outline outline-1 outline-dashed outline-accent/70',
            )}
            style={{
              left: `${(link.left / Math.max(layer.widthPt, 1)) * 100}%`,
              top: `${(link.top / Math.max(layer.heightPt, 1)) * 100}%`,
              width: `${(link.width / Math.max(layer.widthPt, 1)) * 100}%`,
              height: `${(link.height / Math.max(layer.heightPt, 1)) * 100}%`,
              // Ссылка видна: без подчёркивания адрес в тексте ничем не
              // отличается от обычных слов, и человек решает, что ссылка не
              // определена. Это и записанная в файл ссылка: документ рисует
              // её обычным чёрным текстом, а не синим с подчёркиванием.
              borderBottom:
                '1px solid color-mix(in oklab, var(--accent) 55%, transparent)',
            }}
          />
        );
      })}
    </div>
  );
});

/**
 * Прозрачные зоны над упоминаниями целей — «Table 4», «Figure 2», «[128]».
 *
 * Слой **не перехватывает мышь**: указатель должен остаться в текстовом
 * слое, иначе выделение текста не начиналось бы на словах «Table 4», а
 * человек лишился бы возможности выделить фразу вместе с ними. Поэтому
 * зоны только рисуются, а попадание курсора просчитывает сам просмотрщик.
 *
 * Постоянно подсвечены только «Table 4» и «Figure 2» — их на странице
 * десятки, и по ним видно, что слово кликабельно. Ссылки на литературу
 * («[128]») в статье сотни, и подсветка всех превратила бы страницу в
 * кашу: их видно только под курсором.
 */
const MentionLayer = memo(function MentionLayer({
  layer,
  hovered,
}: {
  layer: PageTextLayer;
  /** Подсвеченное упоминание — по индексу в списке. */
  hovered: number | null;
}) {
  if (layer.mentions.length === 0) return null;
  return (
    <div className="pointer-events-none absolute inset-0" style={{ zIndex: 3 }}>
      {layer.mentions.map((mention, index) => {
        const active = hovered === index;
        const quiet = mention.kind === 'reference' && !active;
        return (
          <span
            key={index}
            className={clsx(
              'absolute rounded-[2px] transition-colors',
              active
                ? 'bg-accent/25 ring-1 ring-accent/70'
                : quiet
                  ? 'bg-transparent'
                  : 'bg-accent/10',
            )}
            style={{
              left: `${(mention.left / Math.max(layer.widthPt, 1)) * 100}%`,
              top: `${(mention.top / Math.max(layer.heightPt, 1)) * 100}%`,
              width: `${(mention.width / Math.max(layer.widthPt, 1)) * 100}%`,
              height: `${(mention.height / Math.max(layer.heightPt, 1)) * 100}%`,
            }}
          />
        );
      })}
    </div>
  );
});

/**
 * Сокращения с расшифровками: тонкая подсветка под словом.
 *
 * Подсвечены только те сокращения, у которых расшифровка нашлась в самом
 * документе: остальные слова с заглавными буквами подсвечивать нечем.
 * Слой, как и слой упоминаний, **не перехватывает мышь** — указатель должен
 * оставаться в текстовом слое, иначе выделение текста не работает.
 */
const AbbrevLayer = memo(function AbbrevLayer({
  layer,
  glossary,
}: {
  layer: PageTextLayer;
  glossary: GlossaryEntry[];
}) {
  if (glossary.length === 0) return null;
  const known = new Map(glossary.map((item) => [item.abbr.toLowerCase(), item.definition]));
  const hits: { key: string; left: number; top: number; width: number; height: number }[] = [];
  for (const line of layer.lines) {
    for (const word of line.words) {
      const text = word.text.trim();
      if (!known.has(text.toLowerCase())) continue;
      hits.push({
        key: `${line.top}-${word.left}-${text}`,
        left: word.left,
        top: word.top,
        width: word.width,
        height: word.height,
      });
    }
  }
  if (hits.length === 0) return null;
  return (
    <div className="pointer-events-none absolute inset-0" style={{ zIndex: 2 }}>
      {hits.map((hit) => (
        <span
          key={hit.key}
          className="absolute rounded-[2px] bg-accent/10"
          style={{
            left: `${(hit.left / Math.max(layer.widthPt, 1)) * 100}%`,
            top: `${(hit.top / Math.max(layer.heightPt, 1)) * 100}%`,
            width: `${(hit.width / Math.max(layer.widthPt, 1)) * 100}%`,
            height: `${(hit.height / Math.max(layer.heightPt, 1)) * 100}%`,
          }}
        />
      ))}
    </div>
  );
});

/**
 * QR-коды страницы: рамка вокруг кода и плашка с тем, что в нём зашито.
 *
 * Код в PDF — обычная картинка: по ней нельзя ни кликнуть, ни перейти, и
 * человек, открывший книгу на компьютере, про QR-код и не узнает. Режим
 * подсвечивает код рамкой, а наведением показывает адрес — тот самый, что
 * зашит в коде.
 *
 * Открывается по щелчку только `http`/`https`: код может нести что угодно, а
 * ссылку в документе пишет его автор, и открывать по ней что попало нельзя.
 */
const QrLayer = memo(function QrLayer({
  hits,
  onOpen,
}: {
  hits: QrCodeHit[];
  onOpen: (value: string) => void;
}) {
  const [hovered, setHovered] = useState<number | null>(null);
  if (hits.length === 0) return null;
  const current = hovered === null ? null : (hits[hovered] ?? null);
  return (
    <div className="pointer-events-none absolute inset-0" style={{ zIndex: 4 }}>
      {hits.map((hit, index) => {
        const open = /^(https?:\/\/|mailto:)/i.test(hit.value.trim());
        return (
          <span
            key={index}
            title={hit.value}
            onPointerEnter={() => setHovered(index)}
            onPointerLeave={() => setHovered((value) => (value === index ? null : value))}
            onPointerDown={(event) => event.stopPropagation()}
            onClick={(event) => {
              event.stopPropagation();
              onOpen(hit.value);
            }}
            className={clsx(
              'absolute rounded-[3px] border-2 transition-colors',
              open ? 'pointer-events-auto cursor-pointer' : 'pointer-events-none',
              hovered === index ? 'border-accent bg-accent/15' : 'border-accent/60',
            )}
            style={{
              left: `${hit.x * 100}%`,
              top: `${hit.y * 100}%`,
              width: `${Math.max(hit.width, 0.01) * 100}%`,
              height: `${Math.max(hit.height, 0.01) * 100}%`,
            }}
          />
        );
      })}
      {current && (
        <span
          className="pointer-events-none absolute z-10 max-w-[70%] truncate rounded bg-black/80 px-2 py-1 text-[11px] text-white shadow-lg"
          style={{
            left: `${current.x * 100}%`,
            top: `${current.y * 100}%`,
            transform: 'translateY(-115%)',
          }}
        >
          {current.value}
        </span>
      )}
    </div>
  );
});

/**
 * Карточка новой ссылки: адрес или страница.
 *
 * Появляется у места, где отпустили кнопку мыши, как окно перевода. Адрес без
 * схемы дополняется сам: `example.com` человек набирает чаще, чем
 * `https://example.com`, и отказ из-за пропущенных восьми букв был бы
 * придиркой.
 */
function LinkDraftCard({
  position,
  pages,
  onCancel,
  onSubmit,
}: {
  position: MenuPosition;
  pages: number;
  onCancel: () => void;
  onSubmit: (target: LinkTarget) => void;
}) {
   const { t } = useLang();
  const [kind, setKind] = useState<'uri' | 'page'>('uri');
  const [address, setAddress] = useState('');
  const [page, setPage] = useState('1');
  const input = useRef<HTMLInputElement>(null);

  useEffect(() => {
    input.current?.focus();
  }, [kind]);

  const normalized = (() => {
    const value = address.trim();
    if (!value) return '';
    if (/^(https?:\/\/|mailto:)/i.test(value)) return value;
    if (/^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(value)) return `mailto:${value}`;
    return `https://${value}`;
  })();
  const pageNumber = Number.parseInt(page, 10);
  const valid =
    kind === 'uri' ? normalized.length > 10 : Number.isInteger(pageNumber) && pageNumber >= 1 && pageNumber <= pages;

  const submit = () => {
    if (!valid) return;
    onSubmit(kind === 'uri' ? { kind: 'uri', uri: normalized } : { kind: 'page', page: pageNumber });
  };

  const field =
    'h-8 w-full rounded-md border border-line-input bg-sunken px-2 text-xs text-primary outline-none focus-visible:border-accent';

  return (
    <FloatingCard position={position} onClose={onCancel} width={320}>
      <div className="space-y-2.5 p-3">
        <p className="flex items-center gap-1.5 text-[11px] font-semibold text-primary">
          <Link2 className="h-3.5 w-3.5 text-accent-soft-fg" />
          {t('viewer.newLink')}</p>
        <div className="flex gap-1 rounded-md bg-sunken p-0.5">
          {(
            [
              ['uri', t('dialogs.api.addressLabel')],
              ['page', t('common.page')],
            ] as const
          ).map(([value, label]) => (
            <button
              key={value}
              type="button"
              onClick={() => setKind(value)}
              className={clsx(
                'flex-1 rounded px-2 py-1 text-[11px] font-medium transition-colors',
                kind === value ? 'bg-panel text-primary' : 'text-muted hover:text-primary',
              )}
            >
              {label}
            </button>
          ))}
        </div>
        {kind === 'uri' ? (
          <input
            ref={input}
            value={address}
            onChange={(event) => setAddress(event.target.value)}
            onKeyDown={(event) => {
              // IME: во время набора Enter подтверждает кандидата, а не
              // отправляет значение — иначе ввод обрывается на полуслове.
              if (event.key === 'Enter' && !isComposingEvent(event.nativeEvent)) submit();
            }}
            placeholder={t('viewer.linkPlaceholder')}
            spellCheck={false}
            className={clsx(field, 'font-mono')}
          />
        ) : (
          <input
            ref={input}
            value={page}
            onChange={(event) => setPage(event.target.value.replace(/\D/g, ''))}
            onKeyDown={(event) => {
              // IME: во время набора Enter подтверждает кандидата, а не
              // отправляет значение — иначе ввод обрывается на полуслове.
              if (event.key === 'Enter' && !isComposingEvent(event.nativeEvent)) submit();
            }}
            inputMode="numeric"
            placeholder={`1–${pages}`}
            className={clsx(field, 'tabular-nums')}
          />
        )}
        <div className="flex justify-end gap-1.5">
          <button
            type="button"
            onClick={onCancel}
            className="rounded-md px-2.5 py-1 text-[11px] text-secondary transition-colors hover:text-primary"
          >
            {t('common.cancel')}</button>
          <button
            type="button"
            onClick={submit}
            aria-disabled={!valid}
            className="rounded-md bg-accent-fill px-2.5 py-1 text-[11px] font-medium text-accent-fg transition-colors hover:bg-accent-fill-hover aria-disabled:cursor-not-allowed aria-disabled:bg-accent-soft aria-disabled:text-accent-soft-fg/70"
          >
            {t('viewer.placeLink')}{!valid && (
              <span className="sr-only">
                {' '}
                — {kind === 'uri' ? t('viewer.enterAddress') : t('viewer.enterPageNumber', { pages: pages })}
              </span>
            )}
          </button>
        </div>
      </div>
    </FloatingCard>
  );
}

// ---------------------------------------------------------------------------
// Рамка обрезки
// ---------------------------------------------------------------------------

/** За что взялись мышью: угол, сторона или рамка целиком. */
type CropGrip = 'nw' | 'n' | 'ne' | 'e' | 'se' | 's' | 'sw' | 'w' | 'move';

/** Наименьшая рамка: меньше уже не обрезка, а случайный щелчок. */
const MIN_CROP_PT = 12;

/** Держит рамку внутри листа и не даёт ей вывернуться наизнанку. */
function clampCrop(draft: CropDraft, box: PageBox): CropDraft {
  // Отрицательные размеры получаются, когда угол протащили за противоположный.
  let { left, top, width, height } = draft;
  if (width < 0) {
    left += width;
    width = -width;
  }
  if (height < 0) {
    top += height;
    height = -height;
  }
  left = Math.min(Math.max(left, 0), Math.max(box.widthPt - MIN_CROP_PT, 0));
  top = Math.min(Math.max(top, 0), Math.max(box.heightPt - MIN_CROP_PT, 0));
  width = Math.min(Math.max(width, MIN_CROP_PT), box.widthPt - left);
  height = Math.min(Math.max(height, MIN_CROP_PT), box.heightPt - top);
  return { page: draft.page, left, top, width, height };
}

/**
 * Рамка обрезки поверх страницы.
 *
 * Появляется сразу по всему листу, и работа с ней — это **сужение**: человек
 * берётся за край или угол и двигает его внутрь. Рисовать рамку с нуля
 * протяжкой нельзя намеренно. Обрезка — это «сколько отрезать от готового
 * листа», а не «выделить кусок на пустом месте»; начинать с пустоты значит
 * заставлять заново обводить то, что и так есть.
 *
 * Цифры в панели инструмента меняются в такт: обе стороны смотрят в одно
 * состояние (`view.cropDraft`) и разойтись не могут.
 */
function CropFrame({
  draft,
  scale,
  box,
  onChange,
  rotation,
  variant = 'crop',
}: {
  draft: CropDraft;
  scale: number;
  box: PageBox;
  onChange: (draft: CropDraft) => void;
  /** Поворот вида: под каким углом лежит лист на экране. */
  rotation: ViewRotation;
  /**
   * Вид рамки.
   *
   * `crop` — обрезка: лист за рамкой затемнён, рамка нарисована сплошной.
   * `snapshot` — снимок: затемнения нет (снимают именно эту область, а не
   * «всё остальное»), рамка пунктирная и акцентная.
   * `qr` — область поиска QR-кодов: то же, что снимок, но по рамке видно,
   * где именно ищутся коды.
   */
  variant?: 'crop' | 'snapshot' | 'qr';
}) {
   const { t } = useLang();
  const surface = useRef<HTMLDivElement>(null);
  const drag = useRef<{ grip: CropGrip; start: MarkupPoint; origin: CropDraft } | null>(null);

  const toPage = (event: React.PointerEvent): MarkupPoint => {
    const rect = surface.current?.getBoundingClientRect();
    if (!rect) return { x: 0, y: 0 };
    return sheetPoint(
      rect,
      event.clientX,
      event.clientY,
      box.width,
      box.height,
      scale,
      rotation,
    );
  };

  const begin = (grip: CropGrip) => (event: React.PointerEvent) => {
    if (event.button !== 0) return;
    // Гасим событие: под рамкой лежит просмотрщик со своими инструментами, и
    // протяжка не должна одновременно рисовать маркером.
    event.preventDefault();
    event.stopPropagation();
    const start = toPage(event);
    drag.current = { grip, start, origin: draft };
    (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
  };

  const move = (event: React.PointerEvent) => {
    const state = drag.current;
    if (!state) return;
    event.preventDefault();
    const point = toPage(event);
    const dx = point.x - state.start.x;
    const dy = point.y - state.start.y;
    const origin = state.origin;
    let next: CropDraft;

    if (state.grip === 'move') {
      // Рамка целиком: размеры не трогаем, только смещаем — и не выпускаем
      // за край листа.
      const left = Math.min(Math.max(origin.left + dx, 0), box.widthPt - origin.width);
      const top = Math.min(Math.max(origin.top + dy, 0), box.heightPt - origin.height);
      next = { ...origin, left, top };
    } else {
      let { left, top, width, height } = origin;
      if (state.grip.includes('w')) {
        left = origin.left + dx;
        width = origin.width - dx;
      }
      if (state.grip.includes('e')) {
        width = origin.width + dx;
      }
      if (state.grip.includes('n')) {
        top = origin.top + dy;
        height = origin.height - dy;
      }
      if (state.grip.includes('s')) {
        height = origin.height + dy;
      }
      next = { page: draft.page, left, top, width, height };
    }

    onChange(clampCrop(next, box));
  };

  const end = () => {
    if (!drag.current) return;
    drag.current = null;
    // Захват указателя браузер снимает сам на отпускание кнопки — вызывать
    // release на слое, который его не брал, значит получить исключение.
    onChange(clampCrop(draft, box));
  };

  const frame = {
    left: draft.left * scale,
    top: draft.top * scale,
    width: draft.width * scale,
    height: draft.height * scale,
  };

  const grips: { grip: CropGrip; x: number; y: number; cursor: string }[] = [
    { grip: 'nw', x: 0, y: 0, cursor: 'nwse-resize' },
    { grip: 'n', x: 0.5, y: 0, cursor: 'ns-resize' },
    { grip: 'ne', x: 1, y: 0, cursor: 'nesw-resize' },
    { grip: 'e', x: 1, y: 0.5, cursor: 'ew-resize' },
    { grip: 'se', x: 1, y: 1, cursor: 'nwse-resize' },
    { grip: 's', x: 0.5, y: 1, cursor: 'ns-resize' },
    { grip: 'sw', x: 0, y: 1, cursor: 'nesw-resize' },
    { grip: 'w', x: 0, y: 0.5, cursor: 'ew-resize' },
  ];

  return (
    <div
      ref={surface}
      // Слой ловит движение и отпускание, но нажатий сам не принимает: щелчок
      // мимо рамки не должен ни начинать новую, ни сбрасывать текущую.
      //
      // Рамка поиска QR-кодов лежит **под** слоем кодов: иначе она перехватила
      // бы щелчок по самому коду, и по ссылке не перейти было бы нечем.
      className={clsx(
        'pointer-events-none absolute inset-0',
        variant === 'qr' ? 'z-[3]' : 'z-30',
      )}
      onPointerMove={move}
      onPointerUp={end}
      onPointerCancel={end}
    >
      <div
        className={clsx(
          'pointer-events-auto absolute',
          variant === 'crop' ? 'border border-white/90' : 'border-2 border-dashed border-accent',
        )}
        style={{
          ...frame,
          // Затемнение снаружи — одной тенью вместо четырёх накладок: она
          // обрезается по краю страницы и не мешает попадать в ручки.
          // У снимка затемнения нет: там снимают область, а не «остальное».
          boxShadow: variant === 'crop' ? '0 0 0 9999px rgba(0, 0, 0, 0.45)' : undefined,
          cursor: 'move',
        }}
        onPointerDown={begin('move')}
      >
        {/* Линии третей — привычная подсказка кадрирования. */}
        {variant === 'crop' && (
          <div className="pointer-events-none absolute inset-0">
            <div className="absolute inset-y-0 left-1/3 w-px bg-white/25" />
            <div className="absolute inset-y-0 left-2/3 w-px bg-white/25" />
            <div className="absolute inset-x-0 top-1/3 h-px bg-white/25" />
            <div className="absolute inset-x-0 top-2/3 h-px bg-white/25" />
          </div>
        )}

        {grips.map((item) => (
          <span
            key={item.grip}
            onPointerDown={begin(item.grip)}
            className={clsx(
              'pointer-events-auto absolute h-3 w-3 rounded-sm border shadow',
              variant === 'crop' ? 'border-line bg-white' : 'border-accent bg-base',
            )}
            style={{
              left: `calc(${item.x * 100}% - 6px)`,
              top: `calc(${item.y * 100}% - 6px)`,
              cursor: item.cursor,
            }}
          />
        ))}

        <span className="pointer-events-none absolute -top-6 left-0 rounded bg-base/85 px-1.5 py-0.5 text-[10px] tabular-nums text-primary">
          {Math.round(draft.width)} × {Math.round(draft.height)} {t('tools.edit.unit.pt')}</span>
      </div>
    </div>
  );
}

// ---------------------------------------------------------------------------
// Одна страница
// ---------------------------------------------------------------------------

const PageSlot = memo(function PageSlot({
  box,
  /** Поворот вида: под каким углом лежит лист на экране. */
  rotation,
  /** Ночной режим: лист показывается тёмным. */
  night,
  scale,
  src,
  onShown,
  textLayer,
  selection,
  selectable,
  linksInteractive,
  linksOutlined,
  onFollowLink,
  onPreviewMention,
  onJumpMention,
  onClosePreview,
  glossary,
  onHoverAbbrev,
  crossref,
  abbrev,
  qrHits,
  onOpenQr,
  markup,
  live,
  crop,
  onCropChange,
  qr,
  onQrChange,
  snapshot,
  onSnapshotChange,
  registerRef,
  search,
  redactions,
  sharpUrl,
  sharpRect,
  documentKey,
}: {
  box: PageBox;
  rotation: ViewRotation;
  night: boolean;
  scale: number;
  /** Адрес картинки страницы, `null` — документ ещё открывается. */
  src: string | null;
  /**
   * Адрес видимой области с экрашным разрешением.
   *
   * `null` — область не нужна: лист и так рисуется с достаточной чёткостью.
   */
  sharpUrl: string | null;
  /** Где на странице лежит эта область, в пунктах. */
  sharpRect: BoxRect | null;
  /** Документ, которому принадлежит страница: смена убирает прежние картинки. */
  documentKey: string;
  /** Картинка страницы появилась на экране. */
  onShown: (page: number) => void;
  textLayer: PageTextLayer | null;
  /** Прямоугольники выделения этой страницы — рисуются поверх картинки. */
  selection: SelectionBox[] | undefined;
  selectable: boolean;
  /** Ссылки нажимаются: выделение текста или рука. */
  linksInteractive: boolean;
  /** Показать рамки всех ссылок — выбран инструмент «Ссылка». */
  linksOutlined: boolean;
  onFollowLink: (link: PageLinkBox) => void;
  /** Показать превью цели под курсором. */
  onPreviewMention: (mention: MentionBox, position: MenuPosition) => void;
  /** Перейти к целевой странице. */
  onJumpMention: (page: number) => void;
  /** Закрыть открытое превью цели. */
  onClosePreview: () => void;
  /** Глоссарий документа: сокращения и их расшифровки. */
  glossary: GlossaryEntry[];
  /** Наведение на сокращение: показать расшифровку. */
  onHoverAbbrev: (abbr: string, definition: string | null, position: MenuPosition) => void;
  /** Режим научных статей включён: упоминания подсвечены и ловят щелчок. */
  crossref: boolean;
  /** Функция режима включена: сокращения подсвечены и показывают расшифровку. */
  abbrev: boolean;
  /** QR-коды страницы: пусто — режим выключен или кодов на листе нет. */
  qrHits: QrCodeHit[];
  /** Переход по QR-коду: адрес открывает ядро. */
  onOpenQr: (value: string) => void;
  markup: MarkupItem[];
  /**
   * Живой предпросмотр: то, что рисуется прямо сейчас.
   *
   * `null` — на этой странице ничего не рисуют.
   */
  live: LivePreview | null;
  /** Рамка обрезки, если инструмент открыт именно на этой странице. */
  crop: CropDraft | null;
  onCropChange: (draft: CropDraft) => void;
  /** Рамка поиска QR-кодов: область, в которой их ищут. */
  qr: CropDraft | null;
  onQrChange: (draft: CropDraft) => void;
  /** Рамка снимка: область, которую снимают в буфер обмена. */
  snapshot: CropDraft | null;
  onSnapshotChange: (draft: CropDraft) => void;
  registerRef: (page: number, element: HTMLDivElement | null) => void;
  /**
   * Найденное на этой странице.
   *
   * `null` — поиск не дал находок на этом листе (или поиска не было вовсе).
   */
  search: { hits: SearchHit[]; active: number } | null;
  /**
   * Находки скрытия данных на этой странице.
   *
   * `null` — предпросмотр на этом листе ничего не нашёл.
   */
  redactions: RedactionHit[] | null;
}) {
   const { t } = useLang();
  // Обработчик «картинка показалась» — один на страницу и не меняется: иначе
  // картинка перерисовывалась бы на каждом кадре зума только из-за новой
  // стрелки в пропе.
  const shown = useCallback(() => onShown(box.number), [onShown, box.number]);

  // Ссылка на узел страницы — тоже постоянная: иначе React на каждой
  // перерисовке отвязывал бы узел и привязывал его заново, а карта страниц
  // в просмотрщике мигала бы пустым местом.
  const ref = useCallback(
    (element: HTMLDivElement | null) => registerRef(box.number, element),
    [registerRef, box.number],
  );

  // Упоминание цели под курсором: «Table 4», «Figure 2», «[128]».
  const [hoverMention, setHoverMention] = useState<number | null>(null);

  // Ссылка под курсором: её рамка видна при любом инструменте.
  const [hoverLink, setHoverLink] = useState<number | null>(null);

  /**
   * Превью по наведению.
   *
   * В PDF Scholar превью цели открывается, когда курсор остаётся на
   * упоминании: тянуться к «Ctrl+щелчку» неудобно, а читать с подсказкой
   * рядом — привычно. Задержка обязательна: иначе карточка выскакивала бы
   * при каждом проходе мыши по строке.
   */
  const hoverTimer = useRef<number | null>(null);
  const cancelHover = useCallback(() => {
    if (hoverTimer.current !== null) {
      window.clearTimeout(hoverTimer.current);
      hoverTimer.current = null;
    }
  }, []);

  const startHover = useCallback(
    (mention: MentionBox, x: number, y: number) => {
      if (hoverTimer.current !== null) return;
      hoverTimer.current = window.setTimeout(() => {
        hoverTimer.current = null;
        onPreviewMention(mention, { x, y });
      }, HOVER_PREVIEW_DELAY);
    },
    [onPreviewMention],
  );

  // Страница уехала из-под курсора — превью закрывать не будем: карточка
  // живёт отдельно от страницы, и навести на неё курсор нельзя, если
  // закрывать её при уходе.
  useEffect(() => cancelHover, [cancelHover]);

  /**
   * Упоминание под точкой экрана.
   *
   * Координаты страницы — в пунктах, как у текстового слоя, поэтому координаты
   * экрана делятся на масштаб: сколько пикселей приходится на пункт.
   */
  const mentionAt = useCallback(
    (element: HTMLElement, clientX: number, clientY: number) => {
      const mentions = textLayer?.mentions ?? EMPTY_MENTIONS;
      if (mentions.length === 0) return -1;
      const rect = element.getBoundingClientRect();
      const point = sheetPoint(
        rect,
        clientX,
        clientY,
        box.width,
        box.height,
        scale,
        rotation,
      );
      return mentions.findIndex(
        (mention) =>
          point.x >= mention.left - 2 &&
          point.x <= mention.left + mention.width + 2 &&
          point.y >= mention.top - 2 &&
          point.y <= mention.top + mention.height + 2,
      );
    },
    [textLayer, scale, box.width, box.height, rotation],
  );

  /**
   * Ссылка под точкой экрана.
   *
   * Считается вручную, а не через `:hover` на слое ссылок: в большинстве
   * инструментов слой мышь не перехватывает, и рамка под курсором иначе
   * не появилась бы. Координаты — в пунктах, как у текстового слоя.
   */
  const linkAt = useCallback(
    (element: HTMLElement, clientX: number, clientY: number) => {
      const links = textLayer?.links;
      if (!links || links.length === 0) return -1;
      const rect = element.getBoundingClientRect();
      const point = sheetPoint(
        rect,
        clientX,
        clientY,
        box.width,
        box.height,
        scale,
        rotation,
      );
      return links.findIndex(
        (link) =>
          point.x >= link.left - 2 &&
          point.x <= link.left + link.width + 2 &&
          point.y >= link.top - 2 &&
          point.y <= link.top + link.height + 2,
      );
    },
    [textLayer, scale, box.width, box.height, rotation],
  );

  /**
   * Сокращение под точкой экрана.
   *
   * Ищем по словам текстового слоя: у них есть рамки. Расшифровка берётся
   * из глоссария, если он уже построен.
   */
  const abbrAt = useCallback(
    (element: HTMLElement, clientX: number, clientY: number) => {
      const layer = textLayer;
      if (!layer || layer.lines.length === 0) return null;
      const rect = element.getBoundingClientRect();
      const point = sheetPoint(
        rect,
        clientX,
        clientY,
        box.width,
        box.height,
        scale,
        rotation,
      );
      const x = point.x;
      const y = point.y;
      for (const line of layer.lines) {
        for (const word of line.words) {
          if (
            x >= word.left - 1 &&
            x <= word.left + word.width + 1 &&
            y >= word.top - 1 &&
            y <= word.top + word.height + 1
          ) {
            const text = word.text.trim();
            if (!isAbbreviation(text)) return null;
            const definition =
              glossary.find((item) => item.abbr.toLowerCase() === text.toLowerCase())
                ?.definition ?? null;
            return { abbr: text, definition };
          }
        }
      }
      return null;
    },
    [textLayer, scale, glossary, box.width, box.height, rotation],
  );

  /**
   * Щелчок по упоминанию.
   *
   * Обычный щелчок ведёт на целевую страницу — как ссылка в тексте, только
   * без аннотации в файле. С Ctrl (или Cmd) открывается превью: удержание
   * не мешает читать, а переход остаётся обычным щелчком.
   */
  const onMentionClick = useCallback(
    (event: React.MouseEvent<HTMLDivElement>) => {
      if (!crossref) return;
      cancelHover();
      const index = mentionAt(event.currentTarget, event.clientX, event.clientY);
      if (index < 0 || !textLayer) return;
      const mention = textLayer.mentions[index];
      if (event.ctrlKey || event.metaKey) {
        event.preventDefault();
        event.stopPropagation();
        onPreviewMention(mention, { x: event.clientX, y: event.clientY });
        return;
      }
      if (mention.targetPage) {
        event.preventDefault();
        event.stopPropagation();
        // Уходим на целевую страницу — открытое превью там же больше не
        // нужно: человек уже там.
        onClosePreview();
        onJumpMention(mention.targetPage);
      }
    },
    [mentionAt, textLayer, onPreviewMention, onJumpMention, onClosePreview, cancelHover, crossref],
  );

  return (
    <div
      data-page={box.number}
      ref={ref}
      onPointerMove={(event) => {
        // Ссылка под курсором. Пока кнопка нажата, рамку не трогаем: идёт
        // протяжка, и мигать ей на попутных ссылках незачем.
        if (event.buttons === 0) {
          const linkIndex = linkAt(event.currentTarget, event.clientX, event.clientY);
          setHoverLink(linkIndex >= 0 ? linkIndex : null);
        }
        // Выключенный режим: упоминания не показываются, и искать их под
        // курсором незачем.
        if (!crossref) {
          setHoverMention(null);
          cancelHover();
          return;
        }
        const index = mentionAt(event.currentTarget, event.clientX, event.clientY);
        setHoverMention(index >= 0 ? index : null);
        const mention = index >= 0 ? textLayer?.mentions[index] : undefined;
        // Ссылка на литературу («[128]») превью не показывает: цели у неё в
        // документе нет, открывать нечего.
        if (mention && mention.kind !== 'reference') {
          startHover(mention, event.clientX, event.clientY);
        } else {
          cancelHover();
        }
        // Сокращение под курсором: показываем расшифровку, если она уже есть.
        const abbr = abbrAt(event.currentTarget, event.clientX, event.clientY);
        if (abbr) {
          onHoverAbbrev(abbr.abbr, abbr.definition, {
            x: event.clientX,
            y: event.clientY,
          });
        }
      }}
      onPointerLeave={() => {
        setHoverMention(null);
        setHoverLink(null);
        cancelHover();
      }}
      // Именно `capture`: слой ссылок лежит выше и перехватил бы щелчок по
      // упоминанию раньше, чем до него дойдёт обычный обработчик. В фазе
      // захвата мы видим щелчок первым и можем остановить его.
      onClickCapture={onMentionClick}
      className="absolute overflow-hidden rounded-sm bg-white shadow-lg shadow-black/40 ring-1 ring-black/20"
      style={
        {
          // Лист встаёт в своё место по центру: при повороте вида он уже не
          // совпадает с местом, и без этого наползал бы на соседей.
          left: box.left + (box.slotWidth - box.width) / 2,
          top: box.top + (box.slotHeight - box.height) / 2,
          width: box.width,
          height: box.height,
          // Поворот — только на экране: файл остаётся прямым, и «Сохранить»
          // ничего в нём не меняет.
          transform: rotation ? `rotate(${rotation}deg)` : undefined,
          // Ночной режим. Фильтр ложится на лист, а не на окно: иначе тёмным
          // станет весь интерфейс.
          filter: night ? NIGHT_FILTER : undefined,
          // Масштаб отдаётся слоям одной переменной. Благодаря ей текстовый
          // слой при изменении зума не переписывается вовсе: браузер сам
          // пересчитывает кегль по этой величине.
          '--pv-scale': scale,
        } as React.CSSProperties
      }
    >
      {src ? (
        <SwapImage src={src} alt={t('viewer.pageNumber', { n: box.number })} onShown={shown} />
      ) : (
        <div className="absolute inset-0 flex items-center justify-center bg-raised text-[11px] text-muted">
          {box.number}
        </div>
      )}

      {/* Видимая область с экрашным разрешением. Идёт сразу за листом: её
          `z-index` равен единице, как у листа и у подсветки найденного, а
          порядок в документе решает, кто поверх. Поэтому подсветка, разметка
          и текстовый слой остаются сверху — мышь по-прежнему выделяет текст,
          а не картинку. */}
      {sharpUrl && sharpRect && (
        <SharpLayer url={sharpUrl} rect={sharpRect} scale={scale} documentKey={documentKey} />
      )}

      {/* Порядок слоёв задан явно: картинка, подсветка выделения, разметка,
          текст. Текстовый слой обязан лежать сверху — под разметкой он
          перестаёт получать нажатия, и выделение мышью не работает. */}

      {/* Подсветка найденного: под разметкой и текстом, но над картинкой. */}
      {search && (
        <SearchLayer
          hits={search.hits}
          active={search.active}
          widthPt={box.widthPt}
          heightPt={box.heightPt}
        />
      )}

      {/* Что найдено под скрытие: тем же порядком, что и подсветка поиска. */}
      {redactions && redactions.length > 0 && (
        <RedactionLayer
          hits={redactions}
          widthPt={box.widthPt}
          heightPt={box.heightPt}
        />
      )}

      <div className="page-markup pointer-events-none absolute inset-0">
        <MarkupShapes items={live?.markup ? [...markup, live.markup] : markup} scale={scale} />
      </div>

      {/* Рамка инструмента, который ещё ничего не записал: ссылка, снимок,
          блок текста. Свой `z-index` обязателен — без него рамка ляжет под
          картинку листа и её не будет видно вовсе. */}
      {live?.frame && <LiveFrame frame={live.frame} scale={scale} />}

      {textLayer && <TextLayer layer={textLayer} selectable={selectable} />}

      {textLayer && <SelectionOverlay layer={textLayer} boxes={selection} />}

      {textLayer && (
        <LinkLayer
          layer={textLayer}
          interactive={linksInteractive}
          outlined={linksOutlined}
          hovered={hoverLink}
          onFollow={onFollowLink}
        />
      )}

      {textLayer && crossref && (
        <MentionLayer layer={textLayer} hovered={hoverMention} />
      )}

      {textLayer && abbrev && (
        <AbbrevLayer layer={textLayer} glossary={glossary} />
      )}

      {qrHits.length > 0 && <QrLayer hits={qrHits} onOpen={onOpenQr} />}

      {crop && (
        <CropFrame draft={crop} scale={scale} box={box} rotation={rotation} onChange={onCropChange} />
      )}

      {qr && (
        <CropFrame
          variant="qr"
          draft={qr}
          scale={scale}
          box={box}
          rotation={rotation}
          onChange={onQrChange}
        />
      )}

      {snapshot && (
        <CropFrame
          variant="snapshot"
          draft={snapshot}
          scale={scale}
          box={box}
          rotation={rotation}
          onChange={onSnapshotChange}
        />
      )}

      {/* Поля формы — последним слоем: они забирают нажатия себе, а всё
          остальное (выделение текста, ссылки) остаётся под ними. */}
      <FormOverlay
        page={box.number}
        widthPt={box.widthPt}
        heightPt={box.heightPt}
        rotation={box.rotation}
        scale={scale}
      />

      <span className="pointer-events-none absolute bottom-1 right-1.5 rounded bg-black/45 px-1 text-[10px] tabular-nums text-white/80">
        {box.number}
      </span>
    </div>
  );
});

// ---------------------------------------------------------------------------
// Просмотрщик
// ---------------------------------------------------------------------------

export function PageView({ doc }: { doc: OpenDocument }) {
   const { t } = useLang();
  const { notify, editInPlace } = useStore();
  const view = useView();
  // Режим QR-кодов и его рамка — отдельными переменными: так зависимости
  // эффектов конкретны, а не «весь объект просмотра».
  const qrTool = view.tool;
  const qrDraft = view.qrDraft;
  const qrHits = view.qrHits;
  const setQrDraft = view.setQrDraft;
  const setQrHits = view.setQrHits;
  const pixelRatio = useDevicePixelRatio();
  const markup = useMarkup();

  const scroller = useRef<HTMLDivElement>(null);
  /** Лента страниц внутри прокрутки: её угол нужен якорю щипка. */
  const lane = useRef<HTMLDivElement>(null);
  const pageRefs = useRef(new Map<number, HTMLDivElement>());
  /** Прошлый набор прямоугольников выделения: перерисовываем только при смене. */
  const lastSelection = useRef('');

  const [textLayers, setTextLayers] = useState<Map<number, PageTextLayer>>(new Map());
  const [textFailure, setTextFailure] = useState<string | null>(null);

  /**
   * Области страниц, нарисованные с экрашным разрешением.
   *
   * На малом зуме лист рисуется целиком, и трёхсот точек на дюйм хватает.
   * На большой — не хватает: картинку растягивает CSS, и буквы мылятся.
   * Тогда вместо целого листа рисуется **видимая часть** с тем же числом
   * пикселей на экранный пиксель, сколько нужно на самом деле.
   *
   * Ключ — номер страницы, значение — область в пунктах от левого верхнего
   * угла видимого листа.
   */
  const [sharp, setSharp] = useState<Map<number, BoxRect>>(new Map());
  /** Прошлое состояние: по нему видно, что область изменилась. */
  const sharpRef = useRef<Map<number, BoxRect>>(sharp);
  // Прямоугольники выделения — по страницам. Их рисует приложение, а не
  // браузер: тот красит выделение по глифам, и выключенная по формату строка
  // рассыпается на куски (см. `TextSelection`).
  const [selection, setSelection] = useState<Map<number, SelectionBox[]>>(new Map());
  // Начальное «1…3» — догадка до первого расчёта раскладки, а не знание о
  // документе: страниц в нём может быть и одна. Текстовый слой по этому
  // диапазону спрашивается только в пределах документа — см. эффект слоя.
  const [visible, setVisible] = useState<{ from: number; to: number }>({ from: 1, to: 3 });
  // Страницы, которые видны на самом деле: ядру нужны для порядка отрисовки.
  const [onscreen, setOnscreen] = useState<{ from: number; to: number }>({ from: 1, to: 1 });
  const [menu, setMenu] = useState<{ position: MenuPosition; actions: (MenuAction | 'separator')[] } | null>(null);
  const [translation, setTranslation] = useState<{ text: string; position: MenuPosition } | null>(null);
  // Индекс целей документа: заголовки таблиц, рисунков и приложений.
  //
  // Ядро проходит по всем страницам и ищет заголовки — на гайдлайне в сто с
  // лишним страниц это десятки секунд. Поэтому индекс **ленивый**: он
  // строится при первом превью, а не при открытии документа. Иначе проход
  // занимал бы движок PDFium, и страницы рисовались бы рывками.
  const [headings, setHeadings] = useState<HeadingBox[]>([]);
  const [headingsBusy, setHeadingsBusy] = useState(false);
  const headingsRequested = useRef(false);
  /**
   * Глоссарий документа: сокращения и их расшифровки.
   *
   * Тоже ленивый: расшифровки ищутся проходом по всему тексту, а он стоит
   * времени. Строится при первом наведении на сокращение.
   */
  const [glossary, setGlossary] = useState<GlossaryEntry[]>([]);
  const glossaryRequested = useRef(false);
  /** Подсказка с расшифровкой сокращения. */
  const [abbrTip, setAbbrTip] = useState<{
    abbr: string;
    definition: string;
    position: MenuPosition;
  } | null>(null);
  /** Сокращение под курсором — ждёт, пока глоссарий достроится. */
  const pendingAbbrev = useRef<{ abbr: string; position: MenuPosition } | null>(null);
  // Превью цели, открытое под курсором.
  const [previewMention, setPreviewMention] = useState<{
    mention: MentionBox;
    position: MenuPosition;
  } | null>(null);
  const settings = useSettings();
  /**
   * Режим научных статей: превью целей по Ctrl и щелчку.
   *
   * Выключенная настройка отключает всё сразу: и подсветку упоминаний, и
   * перехват щелчка, и поиск целей по документу. Иначе выключенный режим
   * продолжал бы стоить работы: индекс целей строится проходом по всем
   * страницам.
   *
   * Режим — общий переключатель: пока он выключен, не работает ни одна его
   * функция, а тумблеры функций в настройках неактивны.
   */
  const crossrefOn = scientificModeOn(settings.viewer.crossrefPreview);
  /**
   * Функции режима включаются вместе с ним, но каждая — своим тумблером.
   *
   * Общий переключатель отвечает за режим целиком, отдельные — за его
   * части: превью целей и подсказки сокращений можно оставить, а зум по
   * колонке работает только вместе с режимом.
   */
  const targetsOn = crossrefOn && settings.viewer.targetsPreview;
  const abbrevOn = crossrefOn && settings.viewer.abbrevHints;
  /** Зум по ширине колонки — тоже функция режима. */
  const columnOn = crossrefOn && settings.viewer.columnZoom;
  /** Рамки новой ссылки: протянуты или сняты с выделенного текста, ждут адреса. */
  const [linkDraft, setLinkDraft] = useState<{
    page: number;
    rects: MarkupRect[];
    position: MenuPosition;
  } | null>(null);
  const [drag, setDrag] = useState<{ page: number; start: MarkupPoint; current: MarkupPoint } | null>(null);
  /**
   * Рамка снимка: область, которую берут в буфер обмена.
   *
   * Раньше снимок делался сразу по отпусканию мыши: рамку приходилось
   * тянуть точно, а ошибиться было нечем — область уже в буфере. Теперь
   * рамка остаётся на листе, её можно поправить за ручку и только потом
   * снять.
   */
  const [snapshotDraft, setSnapshotDraft] = useState<CropDraft | null>(null);

  const scale = view.zoom * PT_TO_PX;
  /**
   * Зум, на котором просмотрщик остановился.
   *
   * Пока идёт щипок, зум меняется на каждом кадре, а видимая область с
   * экрашным разрешением — это мегабайты картинки на каждый кадр. Поэтому
   * область, как и картинка листа, едет позже: пауза `DPI_SETTLE_MS`.
   */
  const [settledZoom, setSettledZoom] = useState(view.zoom);
  useEffect(() => {
    if (settledZoom === view.zoom) return;
    const timer = window.setTimeout(() => setSettledZoom(view.zoom), DPI_SETTLE_MS);
    return () => window.clearTimeout(timer);
  }, [view.zoom, settledZoom]);
  /** Зум устоялся — значит, область можно пересчитывать. */
  const zoomSettled = settledZoom === view.zoom;
  /**
   * Разрешение видимой области — по пикселю картинки на экранный пиксель.
   *
   * Нужно ровно столько, сколько требует масштаб: меньше — мыло, больше —
   * лишняя работа. Разрешение берётся от **устоявшегося** зума: пока жест
   * идёт, область прежняя и растянутая вместе с листом.
   */
  const sharpDpi = sharpDpiFor(settledZoom, pixelRatio);
  /**
   * Нужна ли отдельная область с экрашным разрешением.
   *
   * Пока лист умещается в потолок по разрешению, она не нужна: картинка
   * страницы и так резкая. Дальше — нужна, и чем крупнее зум, тем обязательнее.
   */
  const sharpOn = sharpDpi > MAX_PAGE_DPI;
  // Раскладка зависит от текущей страницы только в одиночном режиме: там
  // показывается один лист, и он меняется. В ленте и в развороте страница в
  // раскладке не участвует — а пересборка на каждое изменение номера означала
  // бы, что на книге в сто страниц прокрутка пересобирает сто рамок на
  // каждый шаг.
  const singlePage = view.layout === 'single' ? view.page : 0;
  const layout = useMemo(
    () => buildLayout(doc, view.zoom, view.layout, singlePage, view.viewRotation),
    [doc, view.zoom, view.layout, singlePage, view.viewRotation],
  );

  /**
   * Листы по номерам.
   *
   * Искать рамку страницы перебором на каждое движение мыши — работа на
   * каждый кадр: при ста страницах список перебирался бы заново.
   */
  const boxesByPage = useMemo(
    () => new Map(layout.boxes.map((box) => [box.number, box])),
    [layout],
  );

  const registerRef = useCallback((page: number, element: HTMLDivElement | null) => {
    if (element) pageRefs.current.set(page, element);
    else pageRefs.current.delete(page);
  }, []);

  // --- Подгонка масштаба под окно ------------------------------------------

  /**
   * Текущий режим подгонки — для наблюдателя размера окна.
   *
   * Наблюдатель переживает смену режима на кадр: пока он не отключился, он
   * успевает вызвать подгонку по **старому** режиму и вернуть масштаб,
   * который приложение только что выставило. Поэтому режим читается из
   * ссылки, а не из замыкания: замыкание живёт до отключения наблюдателя.
   */
  const fitMode = useRef(view.fit);
  fitMode.current = view.fit;

  useEffect(() => {
    const element = scroller.current;
    if (!element || view.fit === 'none' || !doc.info) return;

    const measure = () => {
      // Режим мог смениться, пока наблюдатель ещё жив: тогда подгонки быть
      // не должно — вернётся масштаб, который человек выставил сам.
      if (fitMode.current === 'none') return;
      // Меряем по **самой большой** странице документа, а не по текущей.
      //
      // Страницы бывают разного размера — особенно после вставки сканов, где
      // соседями оказываются лист A4 и обрезок в четверть его. Подгонка по
      // текущей странице пересчитывала масштаб на каждой прокрутке: доехал до
      // мелкой — всё выросло, вернулся — уменьшилось. Со стороны это и есть
      // «зум живёт своей жизнью», причём тем заметнее, чем разнороднее пачка.
      //
      // По самой большой — значит по ширине помещаются все, и при листании
      // ничего не прыгает.
      const pages = doc.info?.pages ?? [];
      if (pages.length === 0) return;
      const page = pages.reduce((widest, candidate) =>
        candidate.widthPt > widest.widthPt ? candidate : widest,
      );
      const tallest = pages.reduce((highest, candidate) =>
        candidate.heightPt > highest.heightPt ? candidate : highest,
      );
      const perRow = view.layout === 'spread' ? 2 : 1;
      const availableWidth = element.clientWidth - GAP * 2 - 12;
      const availableHeight = element.clientHeight - GAP * 2;
      const contentWidth = page.widthPt * PT_TO_PX * perRow + GAP * (perRow - 1);
      const byWidth = availableWidth / contentWidth;
      const byHeight = availableHeight / (tallest.heightPt * PT_TO_PX);
      view.setFittedZoom(view.fit === 'width' ? byWidth : Math.min(byWidth, byHeight));
    };

    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
    // Номера текущей страницы в зависимостях нет намеренно: подгонка считается
    // по всему документу, и пересобирать наблюдатель на каждую прокрутку —
    // это ровно тот лишний пересчёт, из-за которого масштаб и полз.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [view.fit, view.layout, doc.info]);

  // --- Что видно ------------------------------------------------------------

  const recomputeVisible = useCallback(() => {
    const element = scroller.current;
    if (!element || layout.boxes.length === 0) return;
    const screenTop = element.scrollTop;
    const screenBottom = screenTop + element.clientHeight;
    const top = screenTop - element.clientHeight * OVERSCAN;
    const bottom = screenBottom + element.clientHeight * OVERSCAN;

    let from = layout.boxes[layout.boxes.length - 1].number;
    let to = layout.boxes[0].number;
    // То, что видно на самом деле, без запаса. Запас нужен, чтобы лист
    // подъезжал не пустым, но рисовать его нужно после видимого.
    let seen = from;
    let shown = to;
    let current = layout.boxes[0].number;
    let bestOverlap = -1;

    for (const box of layout.boxes) {
      if (box.top + box.height >= top && box.top <= bottom) {
        from = Math.min(from, box.number);
        to = Math.max(to, box.number);
      }
      if (box.top + box.height >= screenTop && box.top <= screenBottom) {
        seen = Math.min(seen, box.number);
        shown = Math.max(shown, box.number);
      }
      // Текущей считаем страницу с наибольшим перекрытием видимой области —
      // это честнее, чем «та, что пересекла верхний край».
      const overlap =
        Math.min(box.top + box.height, screenBottom) - Math.max(box.top, screenTop);
      if (overlap > bestOverlap) {
        bestOverlap = overlap;
        current = box.number;
      }
    }

    // Прокрутка сыплет событиями десятками в секунду. Меняем состояние
    // только когда диапазон действительно сдвинулся — иначе каждое событие
    // приводило бы к перерисовке всей ленты.
    setVisible((previous) =>
      previous.from === from && previous.to === to ? previous : { from, to },
    );
    setOnscreen((previous) =>
      previous.from === seen && previous.to === shown ? previous : { from: seen, to: shown },
    );

    // --- Видимая область с экрашным разрешением ----------------------------
    //
    // На большом зуме целый лист не влезает в потолок по разрешению, и
    // картинку растягивает браузер — оттого и мыло. Видимую часть рисуем
    // отдельно, с тем же числом пикселей на экранный пиксель, сколько нужно
    // на самом деле.
    if (!sharpOn) {
      // Область не нужна: лист и так резкий. Прежние убираем.
      if (sharpRef.current.size > 0) {
        sharpRef.current = new Map();
        setSharp(sharpRef.current);
      }
    } else if (zoomSettled && lane.current) {
      // Пока идёт жест, область прежняя: она растянута вместе с листом, а
      // перерисовка на каждом кадре жеста стоила бы мегабайт картинки.
      const viewport = {
        left: element.scrollLeft - lane.current.offsetLeft,
        top: element.scrollTop - lane.current.offsetTop,
        width: element.clientWidth,
        height: element.clientHeight,
      };
      const marginX = (viewport.width * SHARP_MARGIN) / scale;
      const marginY = (viewport.height * SHARP_MARGIN) / scale;
      const next = new Map<number, BoxRect>();
      for (const box of layout.boxes) {
        if (box.number < seen || box.number > shown) continue;
        const region = visibleRegion(box, viewport, scale);
        if (!region) continue;
        // Область уже нарисована и в окно помещается — перерисовывать нечего.
        const drawn = sharpRef.current.get(box.number);
        if (drawn && regionCovers(drawn, region)) {
          next.set(box.number, drawn);
          continue;
        }
        next.set(box.number, expandRegion(region, marginX, marginY, box));
      }
      if (!sameRegions(sharpRef.current, next)) {
        sharpRef.current = next;
        setSharp(next);
      }
    }

    if (current !== view.page) view.setPage(current);
    // Положение в документе запоминаем на каждой прокрутке: вернувшись к
    // вкладке, человек должен попасть туда же, где остановился, а не к
    // началу документа.
    const anchor = anchorAt(layout.boxes, screenTop);
    if (anchor) view.rememberPosition(doc.id, anchor);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [layout, view.page, scale, settledZoom, zoomSettled]);

  // Последний пересчёт видимого: он нужен наблюдателю размера окна, который
  // подписан один раз и не должен знать про смену зависимостей.
  const recomputeRef = useRef(recomputeVisible);
  recomputeRef.current = recomputeVisible;

  // Что видимо сейчас — сообщаем ядру.
  //
  // Ядро рисует страницы по очереди и без этого знания брало задания по
  // порядку запросов браузера, а браузер просит картинки в порядке
  // документа: первым доезжал последний лист, а видимый — последним. На
  // книге это и было «рывками» — картинки появлялись снизу вверх.
  useEffect(() => {
    const token = doc.pageToken;
    if (!token) return;
    api.setPageViewport(token, onscreen.from, onscreen.to).catch(() => undefined);
  }, [doc.pageToken, onscreen.from, onscreen.to]);

  useEffect(() => {
    recomputeVisible();
  }, [recomputeVisible]);

  // Размер окна изменился — изменилась и видимая область.
  //
  // Прокрутка и смена масштаба её пересчитывают, а вот перетаскивание края
  // окна — нет: масштаб при этом не меняется, и без этого область осталась бы
  // прежней, а новая полоса экрана осталась бы без чёткой картинки.
  useEffect(() => {
    const element = scroller.current;
    if (!element) return;
    const observer = new ResizeObserver(() => recomputeRef.current());
    observer.observe(element);
    return () => observer.disconnect();
  }, []);

  // --- Отрисовка видимых страниц -------------------------------------------

  // Цикла отрисовки здесь больше нет: страницу качает браузер по адресу из
  // `pageUrl`. Осталась только отметка «картинка на экране» — её ждёт
  // разметка, чтобы снять с наложения уже записанный штрих.
  //
  // Сигнал стал точнее прежнего. Раньше наложение снималось по ответу ядра —
  // то есть когда картинка ещё только начинала свой путь во фронтенд. Теперь
  // это `onLoad` самого `<img>`, то есть буквально «страница перерисована»,
  // как и написано в `markup.dropApplied`.
  // Только сама функция: весь объект разметки меняется на каждое движение
  // истории (отмена, повтор), и страницы перерисовывались бы без нужды.
  const dropApplied = markup.dropApplied;
  const onPageShown = useCallback(
    (page: number) => {
      dropApplied(page);
    },
    [dropApplied],
  );

  // Разметка по страницам — один раз на изменение списка.
  //
  // `markup.forPage` отдаёт новый массив на каждый вызов, а вызывается он на
  // каждой перерисовке ленты: страницы, у которых свойств не изменилось, всё
  // равно перерисовывались бы целиком — вместе с текстовым слоем. Здесь массив
  // один на страницу и живёт, пока список разметки не поменялся.
  const markupByPage = useMemo(() => {
    const byPage = new Map<number, MarkupItem[]>();
    for (const item of markup.items) {
      // Записанное в картинку (`inImage`) и заказанное на снятие (`erasing`)
      // поверх страницы не рисуются: первое уже в картинке, второе вот-вот
      // исчезнет из неё. Их геометрия нужна только ластику.
      if (item.inImage || item.erasing) continue;
      const list = byPage.get(item.page);
      if (list) list.push(item);
      else byPage.set(item.page, [item]);
    }
    return byPage;
  }, [markup.items]);

  // Найденное — по страницам, один раз на изменение списка.
  //
  // Совпадений бывает много (в книге слово встречается сотни раз), а листы
  // на экране — несколько. Перебирать весь список на каждой странице и на
  // каждой перерисовке незачем: здесь список делится по страницам один раз.
  //
  // `active` — номер совпадения на этой странице, если текущее совпадение
  // именно тут: текущее подсвечено сильнее остальных.
  const searchByPage = useMemo(() => {
    const byPage = new Map<number, { hits: SearchHit[]; active: number }>();
    view.searchHits.forEach((hit, index) => {
      const entry = byPage.get(hit.page) ?? { hits: [], active: -1 };
      entry.hits.push(hit);
      if (index === view.searchCursor) entry.active = entry.hits.length - 1;
      byPage.set(hit.page, entry);
    });
    return byPage;
  }, [view.searchHits, view.searchCursor]);

  // Находки скрытия данных — по страницам, как и найденное: на экране листов
  // несколько, а находок бывает много.
  const redactionsByPage = useMemo(() => {
    const byPage = new Map<number, RedactionHit[]>();
    for (const hit of view.redactionHits) {
      // Находка без экранной рамки — значение поля формы: оно лежит в
      // словаре документа, а не на листе, и показать его негде.
      if (!hit.display) continue;
      const list = byPage.get(hit.page);
      if (list) list.push(hit);
      else byPage.set(hit.page, [hit]);
    }
    return byPage;
  }, [view.redactionHits]);

  // Смена файла обнуляет кэш текстового слоя: содержимое страниц теперь другое.
  //
  // Картинок это не касается — их адреса сменились вместе с пропуском, и
  // прежнюю `SwapImage` держит ровно до прихода новой. Сам браузер этого не
  // делает: новый адрес у того же `<img>` он начинает с пустого места.
  useEffect(() => {
    requestedText.current.clear();
    // Старый текстовый слой убираем **сразу**, не дожидаясь нового.
    //
    // Раньше его оставляли ради плавности: при правке «на месте» геометрия
    // страницы почти всегда та же, и пустой слой означал бы, что выделять на
    // секунду становится нечего. Но одна из правок «на месте» — цензура, и
    // она удаляет слова из файла. Пока на экране висел слой, снятый **до**
    // правки, замазанный текст можно было выделить и скопировать: в документе
    // его уже нет, а в браузере он ещё есть.
    //
    // Секунда без выделения — приемлемая цена. Возможность скопировать то,
    // что человек только что вычеркнул, — нет.
    setTextLayers(new Map());
    // Плашка о сбое относилась к прежнему файлу. Иначе она висела бы до
    // закрытия вкладки — и после отмены правки, и после того, как новый
    // файл прочитался без единой жалобы.
    setTextFailure(null);
  }, [doc.path]);

  // А вот смена документа во вкладке — уже другой файл целиком.
  useEffect(() => {
    // Карту страниц **не** чистим: элементы регистрируются колбэком `ref`,
    // а он срабатывает до `useEffect` — очистка стёрла бы свежие записи, и
    // страница перестала бы находиться по своему номеру (подгонка зума под
    // колонку идёт именно по ней). Размонтирование старых страниц убирает
    // их записи само: колбэк `ref` приходит с `null`.
    setTextLayers(new Map());
    // Найденные коды относятся к прежнему файлу.
    setQrHits([]);
    // Индекс целей относится к прежнему файлу.
    headingsRequested.current = false;
    setHeadings([]);
    // Глоссарий — тоже: расшифровки прежнего файла к новому не относятся.
    glossaryRequested.current = false;
    setGlossary([]);
    setAbbrTip(null);
    pendingAbbrev.current = null;
  }, [doc.id, setQrHits]);

  // Индекс целей документа: заголовки таблиц, рисунков и приложений.
  //
  // Ядро проходит по всем страницам и ищет заголовки — на гайдлайне в сто с
  // лишним страниц это десятки секунд. Поэтому индекс **ленивый**: он
  // строится при первом превью, а не при открытии документа. Иначе проход
  // занимал бы движок PDFium, и страницы рисовались бы рывками.
  //
  // Индекс кэшируется ядром: повторное открытие того же файла идёт мгновенно.
  const loadHeadings = useCallback(() => {
    if (headingsRequested.current) return;
    headingsRequested.current = true;
    setHeadingsBusy(true);
    api
      .crossrefHeadings({ path: doc.path, password: doc.password ?? null })
      .then((list) => setHeadings(list))
      .catch(() => {
        // Целей может не оказаться, и это не ошибка: превью просто не
        // покажется, а документ читается как обычно.
      })
      .finally(() => setHeadingsBusy(false));
  }, [doc.path, doc.password]);

  // Выключили режим — открытое превью закрывается, а индекс целей больше не
  // нужен: упоминания на страницах всё равно не подсвечиваются.
  useEffect(() => {
    setPreviewMention(null);
    setAbbrTip(null);
  }, [crossrefOn]);

  /**
   * Глоссарий документа: сокращения и их расшифровки.
   *
   * Расшифровки ищутся по всему тексту — это тот же проход, что и индекс
   * целей, только по строкам. Поэтому глоссарий тоже ленивый: строится при
   * первом наведении на сокращение.
   */
  const loadGlossary = useCallback(() => {
    if (glossaryRequested.current) return;
    glossaryRequested.current = true;
    api
      .glossary({ path: doc.path, password: doc.password ?? null })
      .then((list) => {
        setGlossary(list);
        // Сокращение, под которым стоял курсор, пока глоссарий строился:
        // показываем расшифровку сразу, не дожидаясь нового движения мыши.
        const pending = pendingAbbrev.current;
        if (!pending) return;
        const found = list.find(
          (item) => item.abbr.toLowerCase() === pending.abbr.toLowerCase(),
        );
        if (found) {
          setAbbrTip({
            abbr: pending.abbr,
            definition: found.definition,
            position: pending.position,
          });
        }
      })
      .catch(() => {
        // Расшифровок может не оказаться: подсказка просто не покажется.
      });
  }, [doc.path, doc.password]);

  /**
   * Наведение на сокращение.
   *
   * Если расшифровка уже известна — показываем её сразу. Если нет — глоссарий
   * строится, а подсказка появится, когда он будет готов.
   */
  const hoverAbbrev = useCallback(
    (abbr: string, definition: string | null, position: MenuPosition) => {
      if (!abbrevOn) return;
      if (definition) {
        setAbbrTip({ abbr, definition, position });
        return;
      }
      pendingAbbrev.current = { abbr, position };
      loadGlossary();
    },
    [abbrevOn, loadGlossary],
  );

  // --- Текстовый слой -------------------------------------------------------

  // Слой слов подгружаем всегда, а не только под инструмент «Выделение»:
  // по нему работают выделение, копирование и контекстное меню, и держать его
  // в зависимости от режима указателя — значит терять их при каждом
  // переключении на «Руку».
  //
  // Мышь он перехватывает только там, где это уместно: под карандашом или
  // ластиком слой должен пропускать нажатия к странице.
  // Маркера в этом списке нет намеренно. Раньше он работал только по выделению
  // текста — а значит, на скане не работал вовсе: выделять там нечего. Теперь
  // маркер ведут протяжкой по странице, и текстовый слой не должен перехватывать
  // у него нажатие. Подсветка по выделению осталась в контекстном меню.
  const selectableTools: PointerTool[] = ['select', 'redact'];
  // Маркер в режиме «только текст» работает выделением: слой обязан получать
  // нажатия, иначе выделять нечем.
  const highlightByText =
    view.tool === 'highlight' && view.markupStyle.highlightMode === 'text';
  // Ссылка в режиме «выделение»: рамку не тянут, а выделяют фразу, и ссылка
  // ложится на её строки.
  const linkByText = view.tool === 'link' && view.markupStyle.linkMode === 'text';
  const textSelectable = selectableTools.includes(view.tool) || highlightByText || linkByText;
  // Редактор тянет рамку для блока текста и пометки области. В правке
  // готового текста мышь щёлкает по строкам, и рамка там не нужна. Картинку
  // рамкой тоже не вставляют: её ставит кнопка ленты и пункт меню «Вставить
  // картинку сюда…» — там рамка задаётся сама, а протяжка по листу только
  // мешала выбирать и двигать уже стоящие картинки.
  const editorDrawing =
    view.tool === 'edit' &&
    view.editorOnPage !== null &&
    view.editorOnPage.action !== 'replace' &&
    view.editorOnPage.action !== 'image';

  // Отметка «уже спрашивали» живёт в ref, а не в состоянии: иначе каждый
  // ответ ядра менял бы зависимость эффекта и запускал его заново.
  const requestedText = useRef(new Set<number>());

  // Слой запрашивается по **пути и паролю**, а не по объекту-источнику.
  //
  // Здесь когда-то стоял `useMemo(() => sourceOf(doc), [doc])` — новый объект
  // на каждое обновление документа в сторе. Пока он был в зависимостях,
  // эффект перезапускался чаще, чем ядро успевало ответить: уход в `cleanup`
  // выставлял `cancelled`, пришедший ответ выбрасывался, отметка «спрашивали»
  // снималась — и так по кругу. Слоя не появлялось вовсе, а выделение
  // «оживало» после любого действия, которое давало паузу в перерисовках.
  //
  // Здесь же зависимости — числа и строки, поэтому эффект перезапускается
  // ровно тогда, когда действительно сменились страницы или файл.
  const sourcePath = doc.path;
  // Сколько страниц в документе и с какого файла это известно. Тоже
  // примитивы, по той же причине. `info.path` — ровно та строка, по которой
  // ядро снимало сведения, поэтому с `doc.path` она сравнивается напрямую.
  const knownPages = doc.info?.pageCount ?? 0;
  const knownFor = doc.info?.path ?? null;

  // Путь, актуальный прямо сейчас. Нужен, чтобы отличить «ответ устарел, файл
  // сменился» от «эффект просто перезапустился».
  const latestPath = useRef(sourcePath);
  useEffect(() => {
    latestPath.current = sourcePath;
  }, [sourcePath]);

  useEffect(() => {
    // Отмены здесь нет намеренно, и это главное.
    //
    // Раньше уход в `cleanup` выставлял `cancelled`, и пришедший ответ ядра
    // **выбрасывался**. А перезапускается этот эффект часто: видимый диапазон
    // меняется при первом же расчёте раскладки, при прокрутке, при зуме. Ядро
    // не успевало ответить до следующего перезапуска, отметка «уже спрашивали»
    // снималась, запрос уходил снова — и так по кругу, пока что-нибудь не
    // давало паузу. Слоя не появлялось вовсе.
    //
    // Отсюда и загадочное «выделение оживает после инструмента из
    // „Комментариев“»: запись разметки меняет путь документа, перерисовки на
    // миг затихают, и один из запросов наконец доезжает.
    //
    // Ответ же устаревает не от перезапуска, а только от смены файла — её и
    // проверяем, сравнивая путь. Всё остальное сохраняем: данные верны для той
    // страницы, для которой их просили.
    //
    // Спрашиваем только страницы, которые в документе есть. Видимый диапазон
    // сам по себе на это не годится: до первого расчёта раскладки в нём стоит
    // начальное «1…3», и одностраничный файл получал от ядра «Страницы 3 нет:
    // в документе 1» — с плашкой о сбое, хотя слой единственной страницы
    // приходил исправно.
    const first = Math.max(1, visible.from);
    const last = Math.min(visible.to, knownPages);
    // Но и число страниц бывает не про тот файл. Правка «на месте» меняет
    // путь сразу, а сведения о новом файле приходят следом (`editInPlace`:
    // сначала `edited`, потом `loadDocument`). В этом окне раскладка ещё
    // прежняя — удалили последний лист, а она его помнит. Отказ на страницу,
    // выбранную по чужой раскладке, — не сбой, а устаревшая геометрия: о нём
    // молчим, а когда сведения придут, `knownFor` перезапустит эффект, и он
    // спросит то, что в новом файле действительно есть.
    //
    // После «Сохранить» путь тоже меняется без перезагрузки, и раскладка
    // остаётся снятой с прежнего файла. Отказы там тоже не показываются —
    // но файл тот же байт в байт, что уже прочитался, и отказам взяться
    // неоткуда.
    const geometryIsOurs = knownFor === sourcePath;
    // Слой берём по протоколу, у того же документа, что и картинки.
    //
    // Отдельной командой слой открывал файл заново на каждую страницу: на
    // книге в четыре тысячи страниц это стоило 15 мс у первой страницы и
    // 149 мс у последней, а заодно занимало замок движка — картинки в это
    // время не рисовались вовсе. По протоколу документ уже открыт.
    const token = doc.pageToken;
    if (!token) return;
    (async () => {
      for (let page = first; page <= last; page += 1) {
        if (requestedText.current.has(page)) continue;
        requestedText.current.add(page);
        const askedFor = sourcePath;
        try {
          const data = await fetchTextLayer(token, page);
          if (latestPath.current !== askedFor) {
            // Файл сменился, пока ядро считало. Отметку снимаем: для нового
            // документа страницу никто ещё не спрашивал.
            requestedText.current.delete(page);
            return;
          }
          setTextLayers((current) => {
            const next = new Map(current);
            next.set(page, data);
            return next;
          });
        } catch (error) {
          // Раньше здесь стоял пустой `catch` — и это была ошибка. Отсутствие
          // текста на скане и сбой команды выглядели одинаково: страница просто
          // не выделялась, и понять почему было нечем. Теперь про сбой говорим
          // вслух, а про скан молчим — там выделять действительно нечего.
          requestedText.current.delete(page);
          if (latestPath.current === askedFor && geometryIsOurs) {
            setTextFailure(error instanceof Error ? error.message : String(error));
          }
        }
      }
    })();
  }, [visible.from, visible.to, sourcePath, knownPages, knownFor, doc.pageToken]);

  // --- Подсветка выделения -------------------------------------------------

  // Само выделение остаётся браузерным: порядок элементов в слое уже
  // column-wise, поэтому браузер сам выбирает нужный кусок. Рисует выделение
  // приложение — прямоугольниками по словам: браузерная подсветка идёт по
  // глифам и рассыпается на выключенной по формату строке (см. `TextSelection`).
  // Текст выделения — тоже наш: из слов слоя (см. ниже).
  // Слои ищем прямо в документе, а не по ссылкам на страницы: ссылка может
  // не успеть встать на место (страница перерисовалась), и тогда выделение
  // осталось бы незамеченным.
  const layerElements = useCallback(() => {
    const elements = new Map<number, HTMLElement>();
    for (const node of document.querySelectorAll<HTMLElement>('.text-layer')) {
      const owner = node.closest<HTMLElement>('[data-page]');
      const page = Number(owner?.dataset.page);
      if (owner && Number.isFinite(page)) elements.set(page, node);
    }
    return elements;
  }, []);

  useEffect(() => {
    const update = () => {
      const next = computeSelectionBoxes(window.getSelection(), textLayers, layerElements());
      const key = JSON.stringify([...next.entries()]);
      if (key === lastSelection.current) return;
      lastSelection.current = key;
      setSelection(next);
    };
    document.addEventListener('selectionchange', update);
    return () => document.removeEventListener('selectionchange', update);
  }, [textLayers, layerElements]);

  // Копирование — своё, из слов слоя.
  //
  // Браузер склеивает соседние элементы без пробелов, а в слое каждое слово —
  // отдельный элемент: в буфер ушло бы «1.Папкауголокпластиковая». Текст
  // собираем сами — так же, как его видит человек, и с переводом строки между
  // строками страницы.
  useEffect(() => {
    const onCopy = (event: ClipboardEvent) => {
      const current = window.getSelection();
      if (!current || current.rangeCount === 0) return;
      // Чужое выделение — текст в поле или в чужом окне: не трогаем.
      const anchor = current.anchorNode;
      const element = anchor instanceof Element ? anchor : anchor?.parentElement;
      if (!element?.closest('.text-layer')) return;
      const text = selectionText(current, textLayers, layerElements());
      if (!text) return;
      event.clipboardData?.setData('text/plain', text);
      event.preventDefault();
    };
    document.addEventListener('copy', onCopy);
    return () => document.removeEventListener('copy', onCopy);
  }, [textLayers, layerElements]);

  // --- QR-коды страницы ----------------------------------------------------

  // Коды ищутся там, где человек указал: в рамке, которую он протянул мышью
  // по листу. Искать их на каждой странице при прокрутке было бы дорого — поиск
  // стоит целого рендера области, — а листов без кодов подавляющее
  // большинство. Теперь платит только тот, кто ищет.
  //
  // Пока рамки нет, коды не ищутся вовсе: режим включается — человек сам
  // показывает, где искать.
  useEffect(() => {
    if (qrTool !== 'qr') {
      if (qrDraft) setQrDraft(null);
      if (qrHits.length) setQrHits([]);
      return;
    }
    // Рамку рисуют мышью — она появляется там, где человек провёл, а не сама
    // по себе на весь лист. Поэтому при включении режима рамки ещё нет: она
    // появится после протяжки, и поиск пойдёт по нарисованной области.
    //
    // Рамка живёт на своей странице: перелистывание её не увозит, и вернувшись
    // на свой лист, человек найдёт её на месте.
  }, [qrTool, qrDraft, qrHits, setQrDraft, setQrHits]);

  // Поиск кодов в рамке.
  //
  // Ждём паузу: пока рамку тянут, искать нельзя — поиск стоит целого рендера
  // области, и на каждом кадре протяжки это было бы полсотни рендеров. Ответ
  // берём только последний: промежуточные пришли бы уже не про ту рамку.
  const qrSearch = useRef(0);
  useEffect(() => {
    if (qrTool !== 'qr' || !qrDraft) return;
    const token = qrSearch.current + 1;
    qrSearch.current = token;
    // Источник — по пути и паролю, а не по объекту документа: новый объект
    // на каждое обновление в сторе перезапускал бы поиск без причины.
    const source = { path: doc.path, pages: null, password: doc.password ?? null };
    const timer = setTimeout(() => {
      void (async () => {
        try {
          const hits = await api.qrRegionCodes(source, qrDraft.page, {
            x: qrDraft.left,
            y: qrDraft.top,
            width: qrDraft.width,
            height: qrDraft.height,
          });
          if (qrSearch.current !== token) return;
          setQrHits(hits);
        } catch (error) {
          if (qrSearch.current !== token) return;
          notify({
            kind: 'error',
            title: t('viewer.qrNotFound'),
            detail: error instanceof Error ? error.message : String(error),
          });
        }
      })();
    }, 250);
    return () => clearTimeout(timer);
  }, [qrTool, qrDraft, doc.path, doc.password, notify, setQrHits, t]);

  /**
   * Рамка изменилась — прежние находки к ней не относятся.
   *
   * Находки приходят по области, а показываются как рамки на листе. Пока
   * новый поиск не ответил, старые рамки висели бы на странице и сбивали бы
   * с толку: человек смотрит на них, а они — из прежней области.
   */
  const changeQrDraft = useCallback(
    (draft: CropDraft | null) => {
      setQrDraft(draft);
      setQrHits([]);
    },
    [setQrDraft, setQrHits],
  );

  /**
   * Переход по QR-коду.
   *
   * Открываются только `http`, `https` и почта: код может нести что угодно —
   * от адреса сайта до номера телефона, — и открывать по нему что попало
   * нельзя. Остальное показывается плашкой, но не открывается.
   */
  const openQr = useCallback(
    (value: string) => {
      const address = value.trim();
      if (!/^(https?:\/\/|mailto:)/i.test(address)) {
        notify({
          kind: 'error',
          title: t('viewer.notALink'),
          detail: address,
        });
        return;
      }
      api.openLink(address).catch((error: unknown) =>
        notify({
          kind: 'error',
          title: t('viewer.linkFailed'),
          detail: error instanceof Error ? error.message : String(error),
        }),
      );
    },
    [notify, t],
  );

  // Метка выделения снимается на отпускание кнопки — где бы оно ни случилось.
  // Слушатель на окне, а не на слое: кнопку часто отпускают, уведя курсор за
  // пределы страницы, и событие до слоя уже не дойдёт.
  useEffect(() => {
    const clear = () => {
      for (const layer of document.querySelectorAll('.text-layer.selecting')) {
        layer.classList.remove('selecting');
      }
    };
    window.addEventListener('pointerup', clear);
    window.addEventListener('pointercancel', clear);
    return () => {
      window.removeEventListener('pointerup', clear);
      window.removeEventListener('pointercancel', clear);
    };
  }, []);

  // --- Прокрутка к странице -------------------------------------------------

  useEffect(() => {
    const request = view.scrollRequest;
    if (!request) return;
    // Запрос адресован другому документу: это прокрутка чужой книги, и
    // применять её здесь нельзя — иначе новая книга открывалась бы на той
    // странице, на которой кончилась предыдущая.
    if (request.document !== doc.id) return;
    const box = layout.boxes.find((item) => item.number === request.page);
    const element = scroller.current;
    if (!box || !element) return;
    // К найденному месту прокручиваемся точно: показываем верх страницы —
    // искать взглядом среди строк приходилось бы самому. Точка задана в
    // пунктах от верхнего края листа, а полоса — в пикселях, поэтому долю
    // переводим по высоте страницы.
    //
    // Возврат на прежнее место — исключение: там точка встаёт ровно в верхний
    // край окна, без поля сверху, и прокрутка идёт без анимации. Анимация
    // здесь мешает: пока она идёт, подгонка масштаба под новый документ
    // успевает пересчитать раскладку, и плавная прокрутка догоняла бы цель
    // уже по другим координатам.
    const target =
      request.offset === undefined
        ? box.top - GAP
        : box.top +
          (request.offset / Math.max(box.heightPt, 1)) * box.height -
          (request.exact ? 0 : SEARCH_MARGIN);
    element.scrollTo({
      top: Math.max(0, target),
      behavior: request.exact ? 'auto' : 'smooth',
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [view.scrollRequest?.token]);

  // --- Жесты ----------------------------------------------------------------

  // Масштаб меняет `ViewProvider` — он же ловит щипок на уровне окна. Здесь
  // остаётся вторая половина работы: удержать точку под пальцем на месте.
  // Правим прокрутку синхронно с перерисовкой — в обычном эффекте картинка
  // на кадр уезжает, и это видно как рывок.
  const previousZoom = useRef(view.zoom);
  // Раскладка и угол ленты в прокрутке — какими они были на прошлом кадре.
  const previousLayout = useRef(layout);
  const previousLane = useRef({ left: 0, top: 0 });
  // Прокрутка, которую просили в прошлый раз, — дробная, как есть.
  const scrollIntent = useRef<{ left: number; top: number } | null>(null);

  useLayoutEffect(() => {
    const element = scroller.current;
    const from = previousZoom.current;
    previousZoom.current = view.zoom;
    if (!element || !lane.current || from === view.zoom) return;

    // Без точки щипка (кнопки «+/−», ползунок) держим центр видимой области.
    const point = view.pinchPoint;
    const rect = element.getBoundingClientRect();
    const anchorX = point ? point.x - rect.left : element.clientWidth / 2;
    const anchorY = point ? point.y - rect.top : element.clientHeight / 2;

    // Считаем от того, что просили, а не от того, что браузер поставил:
    // прокрутку он округляет до точки экрана, и за щипок в полсотни кадров
    // округление копилось бы. Если между кадрами прокручивали руками,
    // расхождение больше точки — тогда берём настоящее положение.
    const intent = scrollIntent.current;
    const baseLeft =
      intent && Math.abs(intent.left - element.scrollLeft) < 1 ? intent.left : element.scrollLeft;
    const baseTop =
      intent && Math.abs(intent.top - element.scrollTop) < 1 ? intent.top : element.scrollTop;

    // Точку под пальцем держим как место **на листе**, а не как долю всей
    // прокрутки. Прежняя формула `(прокрутка + точка) · отношение` верна,
    // только если растёт всё содержимое, а промежутки между листами и
    // центровка узкой ленты от масштаба не зависят: под пальцем уползало до
    // восьми пунктов за щипок (замер в живом окне), и буквы ехали мимо.
    const was = previousLane.current;
    const x = baseLeft + anchorX - was.left;
    const y = baseTop + anchorY - was.top;
    const old = nearestBox(previousLayout.current.boxes, x, y);
    const now = old && layout.boxes.find((box) => box.number === old.number);
    let left: number;
    let top: number;
    if (old && now) {
      const laneLeft = lane.current.offsetLeft;
      const laneTop = lane.current.offsetTop;
      left = laneLeft + now.left + ((x - old.left) / old.width) * now.width - anchorX;
      top = laneTop + now.top + ((y - old.top) / old.height) * now.height - anchorY;
    } else {
      const ratio = view.zoom / from;
      left = (baseLeft + anchorX) * ratio - anchorX;
      top = (baseTop + anchorY) * ratio - anchorY;
    }
    element.scrollLeft = left;
    element.scrollTop = top;
    scrollIntent.current = { left, top };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [view.zoom]);

  // После любого кадра — запомнить раскладку для следующего изменения
  // масштаба. Идёт после эффекта выше: тот читает ещё прошлые значения.
  useLayoutEffect(() => {
    previousLayout.current = layout;
    if (lane.current) {
      previousLane.current = { left: lane.current.offsetLeft, top: lane.current.offsetTop };
    }
  });

  // Разрешение картинок догоняет масштаб после паузы, а не на каждом кадре.
  //
  // Пока идёт щипок или колесо плывёт к цели, растягивается прежняя
  // картинка: она мягче, зато буквы движутся ровно. Подмена на ходу давала бы
  // новый растр со своим сглаживанием — буквы перескакивали, — и по
  // растеризации на кадр, из которых нужна последняя.
  const wantedDpi = dpiFor(view.zoom, pixelRatio);
  const [dpi, setDpi] = useState(wantedDpi);
  useEffect(() => {
    if (wantedDpi === dpi) return;
    const timer = window.setTimeout(() => setDpi(wantedDpi), DPI_SETTLE_MS);
    return () => window.clearTimeout(timer);
    // Масштаб в зависимостях нарочно: каждый кадр жеста откладывает подмену.
  }, [view.zoom, wantedDpi, dpi]);

  // Сочетания просмотрщика: масштаб, листание, выделение страницы,
  // примечание — те же, что в Word (`app/hotkeys.ts`).
  const pageCount = doc.info?.pageCount ?? layout.boxes.length;
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      const ctrl = event.ctrlKey || event.metaKey;
      // Набор текста — дело поля: Ctrl+A там выделяет набранное, а PageDown
      // листает textarea. Home и End в списке шрифтов — дело списка.
      if (isTypingTarget(event.target) || isListKey(event)) return;
      const element = scroller.current;
      const go = (page: number) => {
        event.preventDefault();
        view.requestScroll(Math.min(Math.max(1, page), pageCount));
      };

      if (ctrl && event.altKey && letterOf(event) === 'm') {
        event.preventDefault();
        startComment();
        return;
      }
      if (ctrl && event.shiftKey && letterOf(event) === 'e') {
        event.preventDefault();
        view.setReviewOpen(!view.reviewOpen);
        return;
      }
      if (event.key === 'Escape') {
        if (view.reviewDraft) view.setReviewDraft(null);
        else if (snapshotDraft) setSnapshotDraft(null);
        else if (linkDraft) setLinkDraft(null);
        else if (view.editorOnPage) {
          // Редактор выключают, только когда рамка не начата: начатую рамку
          // отменяют щелчком мимо. Иначе режим повис бы на половине — слой
          // редактора скрыт, а следующий щелчок по «Текст» его бы выключил
          // вместо того, чтобы войти снова.
          if (!view.editorOnPage.draft) view.toggleEditor(null);
        } else if (view.tool !== 'select' && view.tool !== 'hand') {
          // Указатель тоже сбрасывается: маркер, карандаш и ластик — временные
          // режимы, и выйти из них клавишей обязательно. Раньше это было только
          // крестиком над листом, а его больше нет.
          view.setTool('select');
        }
        return;
      }
      if (ctrl) {
        if (event.key === '=' || event.key === '+') {
          event.preventDefault();
          view.zoomBy(1.25);
        } else if (event.key === '-') {
          event.preventDefault();
          view.zoomBy(1 / 1.25);
        } else if (event.key === '0') {
          event.preventDefault();
          view.setZoom(1);
        } else if (event.key === 'Home') {
          go(1);
        } else if (event.key === 'End') {
          go(pageCount);
        } else if (event.key === 'PageDown') {
          go(view.page + 1);
        } else if (event.key === 'PageUp') {
          go(view.page - 1);
        } else if (letterOf(event) === 'a' && !event.shiftKey && !event.altKey) {
          // Выделить весь текст страницы — её текстового слоя.
          const layer = pageRefs.current.get(view.page)?.querySelector('.text-layer');
          if (layer) {
            event.preventDefault();
            window.getSelection()?.selectAllChildren(layer);
          }
        }
        return;
      }
      if (event.altKey || !element) return;
      if (event.key === 'PageDown' || event.key === 'PageUp') {
        // Экран, а не страница: как в Word. Фокус обычно не в ленте страниц —
        // без этого клавиша не делала бы ничего.
        if (document.activeElement === element) return;
        event.preventDefault();
        element.scrollBy({ top: (event.key === 'PageDown' ? 1 : -1) * element.clientHeight * 0.9 });
      } else if (event.key === 'Home' && document.activeElement !== element) {
        go(1);
      } else if (event.key === 'End' && document.activeElement !== element) {
        go(pageCount);
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [view, pageCount]);

  // «Примечание» из окна правок приходит сигналом: выделение живёт здесь.
  useEffect(() => {
    const onSignal = () => startComment();
    window.addEventListener(SIGNALS.newComment, onSignal);
    return () => window.removeEventListener(SIGNALS.newComment, onSignal);
  });

  // --- Работа мышью ---------------------------------------------------------

  /** Экранная точка → координаты страницы в пунктах. */
  const toPagePoint = useCallback(
    (page: number, clientX: number, clientY: number): MarkupPoint | null => {
      const element = pageRefs.current.get(page);
      const box = boxesByPage.get(page);
      if (!element || !box) return null;
      const rect = element.getBoundingClientRect();
      return sheetPoint(
        rect,
        clientX,
        clientY,
        box.width,
        box.height,
        scale,
        view.viewRotation,
      );
    },
    [boxesByPage, scale, view.viewRotation],
  );

  const pageUnder = (target: EventTarget | null): number | null => {
    const element = (target as HTMLElement | null)?.closest?.('[data-page]');
    const value = element?.getAttribute('data-page');
    return value ? Number(value) : null;
  };

  // --- Подгонка масштаба под ширину колонки --------------------------------

  /**
   * Ожидающая подгонка: колонка, под которую надо встать.
   *
   * Масштаб и прокрутка меняются в два кадра: сначала кадр с новым
   * масштабом, потом — с прокруткой под колонку. Пока прокрутка не
   * применена, колонка лежит здесь.
   */
  const columnFit = useRef<{ page: number; index: number; zoom: number } | null>(null);

  /** Просьба, которую уже разобрали: повторять её нельзя. */
  const columnFitToken = useRef(0);

  /**
   * Поставить колонку в центр окна.
   *
   * Считаем от левого края листа: у страницы своё положение в ленте, у
   * колонки — свои пункты от левого края страницы. Прокрутка — это разница
   * этих двух величин и половины ширины окна.
   */
  const applyColumnFit = useCallback(() => {
    const pending = columnFit.current;
    const element = scroller.current;
    if (!pending || !element || !lane.current) return;
    const box = layout.boxes.find((item) => item.number === pending.page);
    const layer = textLayers.get(pending.page);
    const column = layer?.columns[pending.index];
    if (!box || !column) return;
    const scale = view.zoom * PT_TO_PX;
    const x = lane.current.offsetLeft + box.left + column.left * scale;
    const width = column.width * scale;
    element.scrollLeft = Math.max(0, x - (element.clientWidth - width) / 2);
    columnFit.current = null;
  }, [layout.boxes, textLayers, view.zoom]);

  /**
   * Просьба «подогнать под колонку».
   *
   * Колонку выбирают дважды: сначала по номеру (если знаем), а если номер
   * не задан — по тому, что ближе к середине окна. Так кнопка в строке
   * состояния работает без курсора, а двойной щелчок — точно под колонкой.
   */
  useEffect(() => {
    const request = view.columnRequest;
    if (!request || request.token === columnFitToken.current) return;
    const element = scroller.current;
    if (!element) return;
    const layer = textLayers.get(request.page);
    // Слой мог ещё не прийти: тогда ждём, когда придёт, — эффект перезапустится
    // сам, а просьба останется неразобранной.
    if (!layer || layer.columns.length === 0) return;

    let index = request.index;
    if (index < 0 || index >= layer.columns.length) {
      const page = pageRefs.current.get(request.page);
      const rect = page?.getBoundingClientRect();
      const viewport = element.getBoundingClientRect();
      const center = rect
        ? (viewport.left + element.clientWidth / 2 - rect.left) / scale
        : 0;
      // Высота — по середине видимой части: рамка полосы во всю ширину
      // (заголовок) не должна выиграть у колонки под центром экрана.
      const centerY = rect
        ? (viewport.top + element.clientHeight / 2 - rect.top) / scale
        : undefined;
      index = columnAt(layer.columns, center, centerY);
    }
    if (index < 0) return;
    columnFitToken.current = request.token;

    const column = layer.columns[index];
    const available = element.clientWidth - GAP * 2 - 12;
    const target = clampZoom(available / Math.max(column.width * PT_TO_PX, 1));
    columnFit.current = { page: request.page, index, zoom: target };
    // Подгонка по колонке — ручной масштаб: «по ширине страницы» её тут же
    // перебил бы обратно.
    view.setFit('none');
    view.setZoom(target);
    // Масштаб не изменился — перерисовки не будет, и ждать следующего кадра
    // незачем: центруем сразу.
    if (Math.abs(target - view.zoom) < 0.001) applyColumnFit();
    // Масштаб и `view` — не в зависимостях: зум перезапускал бы подгонку
    // колонки, а `view` меняется на каждый кадр.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [view.columnRequest?.token, textLayers, applyColumnFit]);

  // Подгонку доводим до конца после того, как масштаб применён: по старому
  // масштабу прокрутка считалась бы по старой ширине листа.
  useLayoutEffect(() => {
    const pending = columnFit.current;
    if (!pending) return;
    if (Math.abs(view.zoom - pending.zoom) > 0.001) return;
    applyColumnFit();
  });

  /**
   * Двойной щелчок по полю страницы подгоняет масштаб под колонку под
   * курсором.
   *
   * По самому тексту двойной щелчок выделяет слово — это браузерное
   * поведение, и ломать его нельзя. А щелчок по пустому месту между
   * колонками или по полю свободен, и на двухколоночных статьях он ведёт
   * себя как в sioyek: масштаб встаёт по ширине колонки.
   *
   * Попадание в текст проверяем по **рамкам строк** из слоя, а не по
   * элементу под курсором: строка в слое растянута по ширине (`scaleX`), и
   * её хит-область заходит в поля, а по полю страницы щёлкнуть как раз и
   * нужно.
   */
  const fitColumnUnderCursor = (event: React.MouseEvent) => {
    if (!columnOn) return;
    const page = pageUnder(event.target);
    if (page === null) return;
    const layer = textLayers.get(page);
    if (!layer || layer.columns.length === 0) return;
    const point = toPagePoint(page, event.clientX, event.clientY);
    if (!point) return;
    const onText = layer.lines.some(
      (line) =>
        point.x >= line.left - 1 &&
        point.x <= line.left + line.width + 1 &&
        point.y >= line.top - 1 &&
        point.y <= line.top + line.height + 1,
    );
    if (onText) return;
    const index = columnAt(layer.columns, point.x, point.y);
    if (index < 0) return;
    view.requestColumnFit(index, page);
  };

  /**
   * Прямоугольники выделенного текста, разложенные по страницам.
   *
   * Берутся из разбора страницы (`TextSelection`), а не из браузерных
   * прямоугольников: браузер отдаёт их по кускам глифов, и маркер лёг бы
   * полосками, а на выключенной по формату строке — ещё и не там, где текст.
   */
  const selectionRects = useCallback((): Map<number, MarkupRect[]> => {
    const result = new Map<number, MarkupRect[]>();
    for (const [page, boxes] of selection) {
      result.set(
        page,
        boxes.map((box) => ({
          left: box.left,
          top: box.top,
          width: box.width,
          height: box.height,
        })),
      );
    }
    return result;
  }, [selection]);

  /**
   * Примечание к выделенному тексту — Ctrl+Alt+M, как в Word.
   *
   * Браузер отдаёт выделение россыпью прямоугольников, по одному на кусок
   * строки; в пометку они уходят склеенными по строкам — иначе у фразы из
   * пяти слов было бы пять четырёхугольников, и маркер лёг бы полосками.
   */
  const startComment = () => {
    const byPage = selectionRects();
    const quote = selectionText(window.getSelection(), textLayers, layerElements())
      .replace(/\s+/g, ' ')
      .trim();
    const best = [...byPage.entries()].sort((a, b) => b[1].length - a[1].length)[0];
    if (!best) {
      // Без выделения примечание ставят на место: включается режим с рамкой,
      // и под местом появится поле комментария. Раньше здесь открывалось окно
      // правок с подсказкой, что нажать дальше, — и человек нажимал три
      // кнопки вместо одного движения мышью.
      view.setTool('note');
      return;
    }
    const [page, rects] = best;
    view.setReviewDraft({ page, kind: 'text', rects: mergeLines(rects), quote: quote.slice(0, 200) });
    window.getSelection()?.removeAllRanges();
  };

  const highlightSelection = useCallback(
    (kind: 'highlight' | 'redact') => {
      const byPage = selectionRects();
      if (byPage.size === 0) return false;
      for (const [page, rects] of byPage) {
        markup.add({
          kind,
          page,
          rects,
          strokes: [],
          color: kind === 'highlight' ? view.markupStyle.highlight : '#000000',
          width: 1,
        });
      }
      window.getSelection()?.removeAllRanges();
      return true;
    },
    [markup, selectionRects, view.markupStyle.highlight],
  );

  // Ручка: тянем документ, как лист бумаги.
  const panState = useRef<{ x: number; y: number; left: number; top: number } | null>(null);

  const onPointerDown = (event: React.PointerEvent) => {
    const element = scroller.current;
    if (!element) return;

    if (view.tool === 'hand') {
      panState.current = {
        x: event.clientX,
        y: event.clientY,
        left: element.scrollLeft,
        top: element.scrollTop,
      };
      (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
      return;
    }

    // Правая кнопка — меню, а не начало рамки: иначе в режиме «Новый текст»
    // она открывала бы ещё и поле ввода.
    if (event.button !== 0) return;
    const page = pageUnder(event.target);
    if (page === null) return;
    const point = toPagePoint(page, event.clientX, event.clientY);
    if (!point) return;

    if (view.tool === 'eraser') {
      markup.eraseAt(page, point);
      return;
    }

    // «Только текст» у маркера и «Выделение» у ссылки: рамку не тянем —
    // работает обычное выделение, а действие ложится по нему на отпускание.
    if (highlightByText || linkByText) return;

    if (
      editorDrawing ||
      view.tool === 'pen' ||
      view.tool === 'snapshot' ||
      view.tool === 'link' ||
      view.tool === 'redact' ||
      view.tool === 'highlight' ||
      view.tool === 'rect' ||
      view.tool === 'ellipse' ||
      view.tool === 'note' ||
      // Рамка поиска QR-кодов рисуется мышью, как и рамка снимка: человек
      // показывает, где искать коды, и только там их и ищут.
      view.tool === 'qr'
    ) {
      if (view.tool === 'pen') strokePoints.current = [point];
      setDrag({ page, start: point, current: point });
      (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
    }
  };

  const strokePoints = useRef<MarkupPoint[]>([]);

  /**
   * Карандаш рисуется раз в кадр, а не на каждое событие мыши.
   *
   * Мышь даёт события чаще, чем экран успевает показать кадр, и на быстром
   * движении их набираются десятки в секунду. Если на каждое событие менять
   * состояние, перерисовывается вся лента страниц — а это сотни элементов.
   * Точки штриха лежат в ссылке, а экран обновляется по кадрам.
   */
  const [, repaint] = useReducer((value: number) => value + 1, 0);
  const frame = useRef<number | null>(null);

  const scheduleRepaint = useCallback(() => {
    if (frame.current !== null) return;
    frame.current = window.requestAnimationFrame(() => {
      frame.current = null;
      repaint();
    });
  }, []);

  // Незакрытый кадр не должен перерисовать страницу после снятия штриха.
  useEffect(
    () => () => {
      if (frame.current !== null) window.cancelAnimationFrame(frame.current);
    },
    [],
  );

  const onPointerMove = (event: React.PointerEvent) => {
    const element = scroller.current;
    if (panState.current && element) {
      element.scrollLeft = panState.current.left - (event.clientX - panState.current.x);
      element.scrollTop = panState.current.top - (event.clientY - panState.current.y);
      return;
    }

    if (!drag) {
      if (view.tool === 'eraser' && event.buttons === 1) {
        const page = pageUnder(event.target);
        const point = page === null ? null : toPagePoint(page, event.clientX, event.clientY);
        if (page !== null && point) markup.eraseAt(page, point);
      }
      return;
    }

    const point = toPagePoint(drag.page, event.clientX, event.clientY);
    if (!point) return;
    if (view.tool === 'pen') {
      strokePoints.current.push(point);
      scheduleRepaint();
      return;
    }
    setDrag({
      ...drag,
      current: shapeCorner(drag.start, point, view.tool === 'ellipse' && event.shiftKey),
    });
  };

  /**
   * Указатель отменён системой — жест не дошёл до отпускания.
   *
   * Без этого штрих карандаша остаётся висеть на экране, а рамка — тянуться
   * дальше, и человек не понимает, что произошло. Отменённый жест ничего не
   * оставляет: как будто его и не было.
   */
  const onPointerCancel = () => {
    panState.current = null;
    if (frame.current !== null) {
      window.cancelAnimationFrame(frame.current);
      frame.current = null;
    }
    strokePoints.current = [];
    setDrag(null);
  };

  const onPointerUp = async (event: React.PointerEvent) => {
    panState.current = null;

    if (highlightByText) {
      // Выделение к этому моменту уже собрано браузером — остаётся перевести
      // его в прямоугольники и снять.
      highlightSelection('highlight');
      return;
    }

    if (linkByText) {
      // Ссылка по выделенному тексту: рамки берём из разбора страницы, а не из
      // браузерных прямоугольников, и склеиваем по строкам — у каждой строки
      // выделения своя ссылка. Страницу берём ту, где выделено больше всего:
      // ссылка ставится на одной странице.
      const byPage = selectionRects();
      const best = [...byPage.entries()].sort((a, b) => b[1].length - a[1].length)[0];
      if (best) {
        const [page, rects] = best;
        setLinkDraft({
          page,
          rects: mergeLines(rects),
          position: { x: event.clientX + 8, y: event.clientY + 8 },
        });
        window.getSelection()?.removeAllRanges();
      }
      return;
    }

    if (!drag) return;
    const finished = drag;
    setDrag(null);

    const rect: MarkupRect = {
      left: Math.min(finished.start.x, finished.current.x),
      top: Math.min(finished.start.y, finished.current.y),
      width: Math.abs(finished.current.x - finished.start.x),
      height: Math.abs(finished.current.y - finished.start.y),
    };

    if (editorDrawing && view.editorOnPage) {
      // Простой щелчок без протяжки — рамка по умолчанию, как у заметки: ради
      // одной строки чертить рамку незачем. Картинке и пометке размер по
      // умолчанию не нужен: щелчок мимо не должен ни спрашивать файл, ни
      // оставлять на листе пометку.
      const drawn = rect.width > 16 && rect.height > 16;
      if (!drawn && view.editorOnPage.action !== 'block') return;
      const size = view.markupStyle.noteSize;
      // «Машинка» ставит курсор туда, где щёлкнули: середина строки — под
      // указателем, рамки нет, поле растёт под текст.
      const typewriter = view.editorOnPage.action === 'block' && view.editorOnPage.options.blockStyle === 'typewriter';
      const box = typewriter
        ? {
            left: finished.start.x,
            top: Math.max(0, finished.start.y - size * view.markupStyle.noteLineHeight * 0.5),
            width: Math.max(size * 2, 24),
            height: size * view.markupStyle.noteLineHeight + 2,
          }
        : drawn
          ? rect
          : {
              left: rect.left,
              top: rect.top,
              width: 220,
              height: Math.max(52, size * 3.5),
            };
      view.setEditorOnPage({ ...view.editorOnPage, draft: { page: finished.page, rect: box } });
      return;
    }

    if (view.tool === 'pen') {
      const stroke = strokePoints.current;
      strokePoints.current = [];
      if (stroke.length > 1) {
        markup.add({
          kind: 'ink',
          page: finished.page,
          rects: [],
          strokes: [stroke],
          color: view.markupStyle.ink,
          width: view.markupStyle.inkWidth,
        });
      }
      return;
    }

    if (view.tool === 'highlight') {
      if (rect.width < 2 || rect.height < 2) return;
      // Свободная область красится как протянута — в этом весь смысл режима:
      // на скане и на картинке прилипать не к чему.
      markup.add({
        kind: 'highlight',
        page: finished.page,
        rects: [rect],
        strokes: [],
        color: view.markupStyle.highlight,
        width: 1,
      });
      return;
    }

    if (view.tool === 'note') {
      // Протяжка — примечание к области, щелчок — к точке: примечание ставят
      // и там, где обводить нечего. Область идёт отдельной аннотацией
      // (`/Square`), а не подсветкой: подсветка сделана для текста, и на
      // скане её не видно.
      const drawn = rect.width > 8 && rect.height > 8;
      const anchor = drawn
        ? rect
        : { left: rect.left - 8, top: rect.top - 8, width: 16, height: 16 };
      view.setReviewDraft({
        page: finished.page,
        kind: drawn ? 'area' : 'text',
        rects: [anchor],
      });
      return;
    }

    if (rect.width < 3 || rect.height < 3) return;

    if (view.tool === 'rect' || view.tool === 'ellipse') {
      markup.add({
        kind: view.tool,
        page: finished.page,
        rects: [rect],
        strokes: [],
        color: view.markupStyle.shapeStroke,
        width: view.markupStyle.shapeWidth,
        fill: view.markupStyle.shapeFill,
      });
      return;
    }

    if (view.tool === 'redact') {
      markup.add({
        kind: 'redact',
        page: finished.page,
        rects: [rect],
        strokes: [],
        color: '#000000',
        width: 1,
      });
      return;
    }

    if (view.tool === 'snapshot') {
      // Рамка остаётся на листе: её можно поправить за ручки и только потом
      // снять. Сразу по отпусканию мыши ошибиться было нечем.
      setSnapshotDraft({ page: finished.page, ...rect });
    }

    if (view.tool === 'qr') {
      // Рамка поиска QR-кодов: область, в которой их ищут. Она остаётся на
      // листе — её можно поправить за ручки, и поиск переедет вместе с ней.
      //
      // Слишком малкий след от щелчка рамкой не считается: это был не
      // «указал, где искать», а промах.
      if (rect.width < MIN_CROP_PT || rect.height < MIN_CROP_PT) return;
      changeQrDraft({ page: finished.page, ...rect });
    }

    if (view.tool === 'link') {
      setLinkDraft({
        page: finished.page,
        rects: [rect],
        position: { x: event.clientX + 8, y: event.clientY + 8 },
      });
    }
    // Событие используется только для снятия захвата указателя.
    void event;
  };

  /**
   * Переход по ссылке.
   *
   * Страница — прокрутка к ней. Адрес открывает ядро, и оно же отказывает
   * всему, кроме http, https и mailto: ссылку в документе пишет его автор,
   * а не тот, кто по ней щёлкает.
   */
  const followLink = useCallback(
    (link: PageLinkBox) => {
      if (link.target.kind === 'page') {
        // Назначение может указывать и на конкретное место страницы: без точки
        // открылась бы страница с начала, и место пришлось бы искать самому.
        view.requestScroll(link.target.page, link.target.top ?? undefined);
        return;
      }
      api.openLink(link.target.uri).catch((error: unknown) =>
        notify({
          kind: 'error',
          title: t('viewer.linkFailed'),
          detail: error instanceof Error ? error.message : String(error),
        }),
      );
    },
    // `view.requestScroll` постоянна, а весь `view` меняется на каждый кадр
    // зума — ссылки перерисовывались бы вместе с ним.
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [notify, view.requestScroll],
  );

  /** Открыть превью цели под курсором. */
  const previewMentionAt = useCallback(
    (mention: MentionBox, position: MenuPosition) => {
      if (!targetsOn) return;
      setPreviewMention({ mention, position });
      // Индекс целей нужен только для превью — вот его и пора строить.
      loadHeadings();
    },
    [loadHeadings, targetsOn],
  );

  /** Переход к целевой странице упоминания. */
  const jumpToMention = useCallback(
    (page: number) => {
      view.requestScroll(page);
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [view.requestScroll],
  );

  const placeLink = async (page: number, rects: MarkupRect[], target: LinkTarget) => {
    setLinkDraft(null);
    await editInPlace(
      doc,
      t('shell.ribbon.button.link'),
      (source, output) => api.addLinkRects({ ...source, pages: null }, page, rects, target, output),
      { pages: [page] },
    );
  };

  const dropLink = async (page: number, link: PageLinkBox) => {
    await editInPlace(doc, t('viewer.removeLinkOp'), (source, output) =>
      api.removeLink(
        { ...source, pages: null },
        page,
        { left: link.left, top: link.top, width: link.width, height: link.height },
        output,
      ),
    );
  };

  /**
   * Снимок области: рамку отдаём ядру, оно рисует её из исходника.
   *
   * Раньше кусок вырезался прямо здесь — из той картинки, что уже показана на
   * экране. А она отрисована под текущий масштаб: полтораста точек на дюйм в
   * лучшем случае, а на отдалённом документе и полсотни. В буфер обмена
   * уезжало ровно то, что видно, со всеми потерями, — вставишь в документ и
   * читать нечего.
   *
   * Теперь фронтенд не рисует ничего. Он знает только рамку, а разрешение
   * выбирает ядро: PDFium растеризует нужный кусок страницы заново, при
   * трёхстах точках на дюйм и с векторной чёткостью, независимо от того, как
   * страница выглядела на экране в момент жеста.
   */
  const copySnapshot = async (page: number, rect: MarkupRect) => {
    try {
      // Разрешение не задаём: ядро возьмёт то, в котором растр лежит в самом
      // документе. Фиксированные триста точек портили бы снимок со скана,
      // снятого в шестистах, — а снимок с него обычно и делают ради
      // подробностей.
      if (!doc.pageToken) {
        // Молчаливый выход выглядел бы как «снимок не работает»: человек
        // тянет рамку, отпускает — и ничего не происходит.
        notify({
          kind: 'error',
          title: t('viewer.snapshotFailed'),
          detail: t('viewer.pagesNotLoaded'),
        });
        return;
      }
      // Блоб приезжает готовым: буферу обмена нужен именно он, а через
      // протокол картинка и так двоичная — ни base64, ни разбора data-URL.
      const shot = await fetchSnapshot(doc.pageToken, page, {
        x: rect.left,
        y: rect.top,
        width: rect.width,
        height: rect.height,
      });
      await navigator.clipboard.write([new ClipboardItem({ 'image/png': shot.blob })]);
      notify({
        kind: 'success',
        title: t('viewer.snapshotCopied'),
        detail: t('viewer.snapshotSize', { w: shot.width, h: shot.height, dpi: shot.dpi }),
      });
    } catch (error) {
      notify({
        kind: 'error',
        title: t('viewer.snapshotFailed'),
        detail: error instanceof Error ? error.message : String(error),
      });
    }
  };

  // --- Контекстное меню -----------------------------------------------------

  const onContextMenu = (event: React.MouseEvent) => {
    event.preventDefault();
    const position = { x: event.clientX, y: event.clientY };
    const selected = selectionText(window.getSelection(), textLayers, layerElements()).trim();

    // Над ссылкой — её меню: открыть, скопировать адрес, убрать.
    const linkElement = (event.target as HTMLElement).closest<HTMLElement>('[data-link]');
    const linkPage = Number(linkElement?.dataset.linkPage);
    const link = linkElement
      ? textLayers.get(linkPage)?.links[Number(linkElement.dataset.link)]
      : undefined;
    if (link && !selected) {
      const target = link.target;
      setMenu({
        position,
        actions: [
          {
            id: 'follow',
            label: target.kind === 'page' ? t('viewer.goToPage', { page: target.page }) : t('viewer.openLink'),
            icon: target.kind === 'page' ? FileText : ExternalLink,
            onSelect: () => followLink(link),
          },
          ...(target.kind === 'uri'
            ? [
                {
                  id: 'copy-link',
                  label: t('viewer.copyAddress'),
                  icon: Copy,
                  onSelect: () => copyText(target.uri.replace(/^mailto:/i, ''), notify),
                },
              ]
            : []),
          'separator' as const,
          {
            id: 'remove-link',
            label: link.stored ? t('viewer.removeLink') : t('viewer.nothingToRemove'),
            icon: Link2Off,
            danger: link.stored,
            disabled: !link.stored,
            onSelect: () => void dropLink(linkPage, link),
          },
        ],
      });
      return;
    }

    if (selected) {
      setMenu({
        position,
        actions: [
          {
            id: 'copy',
            label: t('common.copy'),
            icon: Copy,
            hint: 'Ctrl+C',
            onSelect: () => copyText(selected, notify),
          },
          {
            id: 'comment',
            label: t('shell.ribbon.button.addComment'),
            icon: MessageSquarePlus,
            hint: 'Ctrl+Alt+M',
            onSelect: () => startComment(),
          },
          {
            id: 'highlight',
            label: t('viewer.highlight'),
            icon: Highlighter,
            onSelect: () => {
              if (!highlightSelection('highlight')) {
                notify({
                  kind: 'error',
                  title: t('viewer.highlightFailed'),
                  detail: t('viewer.highlightNeedsText'),
                });
              }
            },
          },
          {
            id: 'redact',
            label: t('viewer.redact'),
            icon: Square,
            danger: true,
            onSelect: () => {
              highlightSelection('redact');
              notify({
                kind: 'success',
                title: t('viewer.areaMarked'),
                detail: t('viewer.applyRedactionHint'),
              });
            },
          },
          'separator',
          {
            id: 'translate',
            label: t('catalog.action.translate'),
            icon: Languages,
            onSelect: () => setTranslation({ text: selected, position }),
          },
          {
            // Язык выбирается прямо здесь и запоминается: это та же
            // настройка, что в панели перевода документа.
            id: 'translate-to',
            label: t('viewer.translateTo'),
            onSelect: () => undefined,
            children: LANGUAGES.map((language) => ({
              id: `translate-${language.code}`,
              label: language.label,
              checked: (settings.translation.target ?? 'ru') === language.code,
              onSelect: () => {
                settings.setTranslation({ target: language.code });
                setTranslation({ text: selected, position });
              },
            })),
          },
        ],
      });
      return;
    }

    // В режиме картинок правая кнопка по пустому месту — вставить картинку
    // туда, где щёлкнули. По самой картинке меню своё (`EditorLayer`).
    const editorPage = pageUnder(event.target);
    const editorPoint = editorPage === null ? null : toPagePoint(editorPage, event.clientX, event.clientY);
    const imageMode = view.tool === 'edit' && view.editorOnPage?.action === 'image';

    setMenu({
      position,
      actions: [
        ...(imageMode && editorPage !== null && editorPoint
          ? [
              {
                id: 'insert-image',
                label: t('viewer.insertImageHere'),
                icon: ImagePlus,
                onSelect: () => {
                  if (!view.editorOnPage) return;
                  view.setEditorOnPage({
                    ...view.editorOnPage,
                    draft: {
                      page: editorPage,
                      rect: { left: Math.max(0, editorPoint.x - 100), top: Math.max(0, editorPoint.y - 75), width: 200, height: 150 },
                    },
                  });
                },
              },
              'separator' as const,
            ]
          : []),
        {
          id: 'comment',
          label: t('viewer.markAreaForEdit'),
          icon: MessageSquarePlus,
          onSelect: () => {
            view.setReviewOpen(true);
            if (view.editorOnPage?.action !== 'review') view.toggleEditor('review');
          },
        },
        'separator',
        { id: 'zoom-in', label: t('shell.statusBar.zoomIn'), icon: ZoomIn, onSelect: () => view.zoomBy(1.25) },
        { id: 'zoom-out', label: t('shell.statusBar.zoomOut'), icon: ZoomOut, onSelect: () => view.zoomBy(1 / 1.25) },
        {
          id: 'fit',
          label: t('viewer.fitPage'),
          icon: Maximize,
          onSelect: () => view.setFit('page'),
        },
        'separator',
        {
          id: 'select',
          label: t('viewer.selectionMode'),
          icon: Eye,
          onSelect: () => view.setTool('select'),
        },
        {
          id: 'properties',
          label: t('viewer.documentProperties'),
          icon: Info,
          onSelect: () => view.setPropertiesRequested(true),
        },
      ],
    });
  };

  // --- Отрисовка ------------------------------------------------------------

  // Курсор говорит, что сейчас делает мышь: у карандаша — карандаш, у
  // ластика — ластик, у тех, кто тянет рамку, — рамка. «Рука» — системный
  // курсор захвата: он меняется на «сжатую руку», пока лист тянут.
  const cursorClass = view.tool === 'hand' ? 'cursor-grab active:cursor-grabbing' : '';
  const cursorStyle =
    view.tool === 'hand'
      ? undefined
      : pointerCursor(view.tool, highlightByText || linkByText);

  /**
   * Живой предпросмотр: то, что рисуется прямо сейчас.
   *
   * Считается на каждой перерисовке, а не через `useMemo`: точки штриха лежат
   * в ссылке и меняются на ходу, а экран обновляется по кадрам — по
   * `useMemo` штрих остался бы на том месте, где был в начале жеста.
   */
  const live = livePreview(drag, strokePoints.current, view.tool, view.markupStyle);

  // Лист, на котором сейчас набирают текст: редактор ставится по его углу.
  return (
    <div
      ref={scroller}
      onScroll={recomputeVisible}
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={(event) => void onPointerUp(event)}
      onPointerCancel={onPointerCancel}
      onContextMenu={onContextMenu}
      // `scrollbar-gutter: stable` — вторая половина починки ползущего
      // масштаба: место под вертикальную полосу держится всегда, поэтому её
      // появление не меняет `clientWidth` и подгонке по ширине не от чего
      // раскачиваться. Порог в `setFittedZoom` страхует на случай, если
      // движок эту разметку не поддержит.
      // `min-w-0` — не украшение, без него нет горизонтальной прокрутки.
      //
      // Область просмотра — элемент flex-раскладки, а у такого элемента
      // `min-width` по умолчанию равен `auto`: он **не может стать уже своего
      // содержимого**. Широкая лента просто раздвигала контейнер, тот
      // разрастался вслед за ней, переполнения не возникало — и `overflow`
      // оставался не у дел.
      //
      // Наружу это выходило странно: «Рука» тянула документ вверх и вниз, а
      // вбок не двигала вовсе, будто у неё отнялась одна ось. На листах
      // формата A4 при обычном увеличении беды не видно — лента шире окна и
      // так; заметно стало на документе из обрезанных сканов, где страница
      // узкая, а окно на широком мониторе огромное.
      className={clsx('relative min-w-0 flex-1 overflow-auto bg-panel', cursorClass)}
      // `touch-action: none` не даём: без него пропадёт инерционная прокрутка
      // двумя пальцами, а щипок мы и так перехватываем сами.
      style={{ overscrollBehavior: 'contain', scrollbarGutter: 'stable', cursor: cursorStyle }}
    >
      {/* Снимок: рамка на листе, и её нужно подтвердить. Без кнопок снимок
          был бы «сделан» сразу по отпусканию мыши — и ошибиться было бы
          нечем. Всё про сам режим — название, настройки и пояснение — живёт
          в чипе ленты, а над листом остаётся только то, что относится к
          нарисованной области. */}
      {view.tool === 'snapshot' && snapshotDraft && (
        <SnapshotBar
          draft={snapshotDraft}
          onCopy={() => {
            const draft = snapshotDraft;
            setSnapshotDraft(null);
            void copySnapshot(draft.page, {
              left: draft.left,
              top: draft.top,
              width: draft.width,
              height: draft.height,
            });
          }}
          onCancel={() => setSnapshotDraft(null)}
        />
      )}

      <div
        ref={lane}
        className="relative mx-auto"
        style={{ width: layout.totalWidth, height: layout.totalHeight }}
        // Двойной щелчок по полю страницы — подгонка под колонку под курсором.
        onDoubleClick={fitColumnUnderCursor}
      >
        {layout.boxes
          .filter((box) => box.number >= visible.from && box.number <= visible.to)
          .map((box) => {
            // Область с экрашным разрешением — для этой страницы. Объекты
            // здесь берутся из состояния, и их имена не меняются: иначе
            // `memo` у листа перестал бы работать и лента перерисовывалась
            // бы целиком на каждый кадр.
            const region = sharp.get(box.number) ?? null;
            const sharpUrl =
              region && doc.pageToken
                ? regionUrl(doc.pageToken, box.number, region, sharpDpi)
                : null;
            return (
              <PageSlot
                key={box.number}
                box={box}
                rotation={view.viewRotation}
                night={view.nightMode}
                scale={scale}
                src={doc.pageToken ? pageUrl(doc.pageToken, box.number, dpi) : null}
                sharpUrl={sharpUrl}
                sharpRect={region}
                documentKey={doc.pageToken ?? ''}
                onShown={onPageShown}
                textLayer={textLayers.get(box.number) ?? null}
                selection={selection.get(box.number)}
                selectable={textSelectable}
                linksInteractive={view.tool === 'select' || view.tool === 'hand'}
                linksOutlined={view.tool === 'link'}
                onFollowLink={followLink}
                onPreviewMention={previewMentionAt}
                onJumpMention={jumpToMention}
                onClosePreview={() => setPreviewMention(null)}
                glossary={glossary}
                onHoverAbbrev={hoverAbbrev}
                crossref={targetsOn}
                abbrev={abbrevOn}
                qrHits={qrDraft?.page === box.number ? qrHits : EMPTY_QR}
                onOpenQr={openQr}
                markup={markupByPage.get(box.number) ?? EMPTY_MARKUP}
                live={live && live.page === box.number ? live : null}
                crop={view.cropDraft?.page === box.number ? view.cropDraft : null}
                onCropChange={view.setCropDraft}
                qr={qrDraft?.page === box.number ? qrDraft : null}
                onQrChange={changeQrDraft}
                snapshot={snapshotDraft?.page === box.number ? snapshotDraft : null}
                onSnapshotChange={setSnapshotDraft}
                registerRef={registerRef}
                search={searchByPage.get(box.number) ?? null}
                redactions={redactionsByPage.get(box.number) ?? null}
              />
            );
          })}

        {/* Редактор PDF: правка готового текста, блоки и аннотации. Живёт там
            же, где ввод заметки, и по той же причине.

            При повороте вида эти слои не показываются: они стоят по координатам
            листа, а повёрнутый лист эти координаты уже не описывает — рамки
            разошлись бы с буквами. */}
        {view.tool === 'edit' && view.editorOnPage && view.viewRotation === 0 && (
          <EditorLayer doc={doc} boxes={layout.boxes} scale={scale} />
        )}

        {/* Примечания рецензирования: значки у пометок и поле нового. */}
        {view.viewRotation === 0 && (
          <ReviewLayer boxes={layout.boxes} scale={scale} from={visible.from} to={visible.to} />
        )}
      </div>

      {textFailure && (
        <div className="pointer-events-none absolute inset-x-0 top-2 z-30 flex justify-center">
          <p className="pointer-events-auto max-w-lg rounded-lg border border-warning-line bg-warning-soft px-3 py-1.5 text-[11px] text-warning-fg shadow-lg">
            {t('viewer.textLayerNotRead', { failure: textFailure })}
          </p>
        </div>
      )}

      {menu && (
        <ContextMenu position={menu.position} actions={menu.actions} onClose={() => setMenu(null)} />
      )}

      {translation && (
        <TranslatePopover
          text={translation.text}
          position={translation.position}
          onClose={() => setTranslation(null)}
        />
      )}

      {linkDraft && (
        <LinkDraftCard
          position={linkDraft.position}
          pages={layout.boxes.length}
          onCancel={() => setLinkDraft(null)}
          onSubmit={(target) => void placeLink(linkDraft.page, linkDraft.rects, target)}
        />
      )}

      {previewMention && doc.pageToken && (
        <CrossrefPreview
          mention={previewMention.mention}
          headings={headings}
          busy={headingsBusy}
          token={doc.pageToken}
          position={previewMention.position}
          onClose={() => setPreviewMention(null)}
          onJump={(page) => view.requestScroll(page)}
        />
      )}

      {abbrTip && (
        <FloatingCard position={abbrTip.position} onClose={() => setAbbrTip(null)} width={300}>
          <div className="px-3 py-2">
            <div className="text-[12px] font-semibold text-primary">{abbrTip.abbr}</div>
            <div className="mt-1 text-[11px] leading-snug text-muted">{abbrTip.definition}</div>
          </div>
        </FloatingCard>
      )}

    </div>
  );
}

/**
 * Подтверждение снимка: размер области и два действия.
 *
 * Это единственное, что осталось над листом от прежней полосы режима.
 * Всё про сам режим — название, настройки и пояснение — живёт в чипе
 * ленты, а здесь только то, что относится к нарисованной области: сколько
 * она размером и что с ней делать.
 */
function SnapshotBar({
  draft,
  onCopy,
  onCancel,
}: {
  draft: CropDraft;
  onCopy: () => void;
  onCancel: () => void;
}) {
   const { t } = useLang();
  return (
    // Высота нулевая: полоса висит над лентой страниц и не сдвигает её.
    <div className="pointer-events-none sticky top-2 z-40 flex h-0 justify-center">
      <div className="mp-anim-fade pointer-events-auto flex h-8 items-center gap-2 rounded-full border border-accent-line bg-sunken/95 px-3 text-[11px] text-secondary shadow-xl backdrop-blur">
        <span className="tabular-nums text-muted">
          {Math.round(draft.width)} × {Math.round(draft.height)} {t('tools.edit.unit.pt')}</span>
        <button
          type="button"
          onClick={onCopy}
          className="rounded-full bg-accent-fill px-2 py-0.5 text-[11px] font-medium text-accent-fg transition-colors hover:bg-accent-fill-hover"
        >
          {t('common.copy')}</button>
        <button
          type="button"
          onClick={onCancel}
          className="rounded-full px-2 py-0.5 text-[11px] text-muted transition-colors hover:bg-raised hover:text-primary"
        >
          {t('common.cancel')}</button>
      </div>
    </div>
  );
}

/**
 * Склеивает прямоугольники выделения по строкам.
 *
 * Браузер дробит выделение на куски по элементам текстового слоя: строка
 * из пяти слов — пять прямоугольников, бывает и с зазорами в пробел. Куски
 * одной строки (вертикально почти совпадают) сливаются в один.
 */
function mergeLines(rects: MarkupRect[]): MarkupRect[] {
  const sorted = rects.toSorted((a, b) => a.top - b.top || a.left - b.left);
  const merged: MarkupRect[] = [];
  for (const rect of sorted) {
    const last = merged[merged.length - 1];
    const sameLine =
      last &&
      Math.abs(last.top + last.height / 2 - (rect.top + rect.height / 2)) < Math.min(last.height, rect.height) * 0.5;
    // Разрыв шире кегля — это соседняя ячейка таблицы. Склеивать их нельзя:
    // пометка легла бы через всю строку листа, а не по выделенному тексту.
    const gap = last ? rect.left - (last.left + last.width) : 0;
    const em = last ? Math.min(last.height, rect.height) : 0;
    if (last && sameLine && gap <= em * 0.8) {
      const left = Math.min(last.left, rect.left);
      const right = Math.max(last.left + last.width, rect.left + rect.width);
      const top = Math.min(last.top, rect.top);
      const bottom = Math.max(last.top + last.height, rect.top + rect.height);
      merged[merged.length - 1] = { left, top, width: right - left, height: bottom - top };
    } else {
      merged.push({ ...rect });
    }
  }
  return merged;
}

/**
 * Живой предпросмотр: то, что рисуется прямо сейчас.
 *
 * Живёт **на странице**, а не поверх ленты. Картинка листа лежит со
 * `z-index: 1`, и всё, что нарисовано в ленте без своего `z-index`, ложится
 * под неё: предпросмотр, нарисованный поверх ленты, был не виден вовсе — виден
 * был только записанный в файл результат.
 */
interface LivePreview {
  /** Страница, на которой идёт жест. */
  page: number;
  /** Живая разметка: штрих карандаша или область маркера. */
  markup?: MarkupItem;
  /** Рамка инструмента, который ещё ничего не записал. */
  frame?: { rect: MarkupRect };
}

/**
 * Точка, до которой дотянули фигуру.
 *
 * Круг с Shift остаётся ровным: сторона берётся по более длинному измерению,
 * и круг растёт в ту сторону, куда тянут. Без Shift в рамку вписывается
 * эллипс — так ведут себя редакторы, где круг рисуют протяжкой.
 */
function shapeCorner(start: MarkupPoint, point: MarkupPoint, even: boolean): MarkupPoint {
  if (!even) return point;
  const side = Math.max(Math.abs(point.x - start.x), Math.abs(point.y - start.y));
  return {
    x: start.x + Math.sign(point.x - start.x) * side,
    y: start.y + Math.sign(point.y - start.y) * side,
  };
}

/**
 * Что рисуется прямо сейчас: штрих карандаша, область маркера, плашка
 * цензуры или рамка инструмента.
 *
 * Разметка приходит тем же элементом, что и записанная, — и рисуется тем же
 * кодом. Иначе предпросмотр и результат расходились бы: человек тянул бы
 * рамку, а получал бы подсветку другого цвета или другой плотности.
 */
function livePreview(
  drag: { page: number; start: MarkupPoint; current: MarkupPoint } | null,
  points: MarkupPoint[],
  tool: PointerTool,
  style: {
    ink: string;
    inkWidth: number;
    highlight: string;
    shapeStroke: string;
    shapeFill: string;
    shapeWidth: number;
  },
): LivePreview | null {
  if (!drag) return null;
  const rect: MarkupRect = {
    left: Math.min(drag.start.x, drag.current.x),
    top: Math.min(drag.start.y, drag.current.y),
    width: Math.abs(drag.current.x - drag.start.x),
    height: Math.abs(drag.current.y - drag.start.y),
  };

  if (tool === 'pen') {
    // Штрих показывается с двух точек: одна — это щелчок, а не линия.
    if (points.length < 2) return null;
    return {
      page: drag.page,
      markup: {
        id: 'live-ink',
        kind: 'ink',
        page: drag.page,
        rects: [],
        strokes: [points],
        color: style.ink,
        width: style.inkWidth,
      },
    };
  }

  if (tool === 'highlight') {
    return {
      page: drag.page,
      markup: {
        id: 'live-highlight',
        kind: 'highlight',
        page: drag.page,
        rects: [rect],
        strokes: [],
        color: style.highlight,
        width: 1,
      },
    };
  }

  if (tool === 'rect' || tool === 'ellipse') {
    return {
      page: drag.page,
      markup: {
        id: `live-${tool}`,
        kind: tool,
        page: drag.page,
        rects: [rect],
        strokes: [],
        color: style.shapeStroke,
        width: style.shapeWidth,
        fill: style.shapeFill,
      },
    };
  }

  if (tool === 'redact') {
    // Цензура показывается так, как ляжет: чёрной плашкой поверх текста.
    return {
      page: drag.page,
      markup: {
        id: 'live-redact',
        kind: 'redact',
        page: drag.page,
        rects: [rect],
        strokes: [],
        color: '#000000',
        width: 1,
      },
    };
  }

  // Ссылка, снимок и блок текста: рамка инструмента.
  return { page: drag.page, frame: { rect } };
}

/**
 * Рамка инструмента, который ещё ничего не записал: ссылка, снимок, блок.
 *
 * Лежит на странице, а не поверх ленты, и со своим `z-index`: картинка листа
 * закрывает всё, что нарисовано без него.
 */
function LiveFrame({ frame, scale }: { frame: { rect: MarkupRect }; scale: number }) {
  const { rect } = frame;
  return (
    <div
      className="pointer-events-none absolute z-[5] border-2 border-dashed border-accent-line bg-accent/20"
      style={{
        left: rect.left * scale,
        top: rect.top * scale,
        width: rect.width * scale,
        height: rect.height * scale,
      }}
    />
  );
}

