/**
 * Левая панель: узкая полоса переключения режимов и содержимое выбранного.
 *
 * Полоса остаётся на месте всегда, даже когда панель свёрнута, — иначе
 * содержимое документа прыгало бы на двести пикселей при каждом переключении.
 * Повторное нажатие на активный режим сворачивает панель: так это работает во
 * всех редакторах, и пальцы пользователя это уже знают.
 */

import clsx from 'clsx';
import {
  ArrowUpDown,
  Copy,
  Crop,
  FileDown,
  FilePlus2,
  FileText,
  Images,
  Info,
  KeyRound,
  Layers,
  List,
  PanelLeftClose,
  Paperclip,
  RotateCcw,
  RotateCw,
  ScanText,
  Tag,
  Trash2,
  XSquare,
} from 'lucide-react';
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type RefObject,
} from 'react';

import * as api from '../api/client';
import { thumbnailUrl } from '../api/pages';
import { revealFile } from '../app/desktop';
import { useStore, type OpenDocument } from '../app/store';
import { useDevicePixelRatio, useView, type SidebarMode } from '../app/view';
import { ContextMenu, type MenuAction, type MenuPosition } from './ContextMenu';
import { SwapImage } from './SwapImage';
import {
  Spinner,
  Tooltip,
  formatBytes,
  pages as pagesLabel,
  pagesSpec,
  useSlide,
} from './ui';
import type { DocumentInfo, OutlineNode, PagePlacement } from '../api/types';
import { useLang } from '../lang/react';

function RailButton({
  icon: Icon,
  label,
  active,
  onClick,
}: {
  icon: typeof Images;
  label: string;
  active: boolean;
  onClick: () => void;
}) {
  return (
    <Tooltip label={label}>
      <button
        type="button"
        aria-label={label}
        aria-pressed={active}
        onClick={onClick}
        className={clsx(
          'flex h-9 w-9 items-center justify-center rounded-md transition-colors',
          active
            ? 'bg-accent-soft text-accent-soft-fg'
            : 'text-muted hover:bg-raised hover:text-primary',
        )}
      >
        <Icon className="h-4 w-4" />
      </button>
    </Tooltip>
  );
}

// ---------------------------------------------------------------------------
// Эскизы
// ---------------------------------------------------------------------------

/** Кнопка в плавающей полосе: круглая, потому что полоса сама круглая. */
function PillAction({
  icon: Icon,
  label,
  onClick,
  danger,
}: {
  icon: typeof RotateCw;
  label: string;
  onClick: () => void;
  danger?: boolean;
}) {
  return (
    <Tooltip label={label}>
      <button
        type="button"
        aria-label={label}
        onClick={(event) => {
          // Иначе нажатие дойдёт до миниатюры и заодно перелистнёт документ.
          event.stopPropagation();
          onClick();
        }}
        className={clsx(
          'flex h-6 w-6 items-center justify-center rounded-full transition-colors',
          danger
            ? 'text-danger-fg hover:bg-danger-soft hover:text-danger-fg'
            : 'text-secondary hover:bg-raised hover:text-primary',
        )}
      >
        <Icon className="h-3.5 w-3.5" />
      </button>
    </Tooltip>
  );
}

/**
 * Плавающая полоса над выделенными страницами.
 *
 * Полоса появляется только при выделении и висит над самими отмеченными
 * страницами: там, где человек смотрит. Всё, что в ней, относится ко
 * всему выделению сразу.
 *
 * Действий немного — поворот влево, поворот вправо, удаление. Остальное
 * живёт в меню по правой кнопке: там оно и подавалось, и там его не нужно
 * искать, потому что человек сам показал, чего хочет.
 */
function SelectionBar({
  count,
  what,
  onRotateLeft,
  onRotateRight,
  onDelete,
  move,
}: {
  count: number;
  what: string;
  onRotateLeft: () => void;
  onRotateRight: () => void;
  onDelete: () => void;
  /** Форма «Переместить…» — она занимает место действий, пока открыта. */
  move?: React.ReactNode;
}) {
   const { t } = useLang();
  return (
    <div className="absolute inset-x-0 top-1 z-10 flex justify-center">
      <div className="flex items-center gap-0.5 rounded-full border border-line bg-base/95 px-1 py-0.5 shadow-lg backdrop-blur">
        {move ?? (
          <>
            {/* Счётчик — только когда отмечено больше одной страницы. Для одной
                страницы он ничего не говорит: её и так видно по обводке. */}
            {count > 1 && (
              <span
                title={t('viewer.sidebar.selectedPages', { count: count })}
                className="rounded-full bg-accent-soft px-1.5 text-[10px] font-semibold tabular-nums text-accent-soft-fg"
              >
                {count}
              </span>
            )}
            <PillAction
              icon={RotateCcw}
              label={t('viewer.sidebar.rotateLeftOf', { what: what })}
              onClick={onRotateLeft}
            />
            <PillAction
              icon={RotateCw}
              label={t('viewer.sidebar.rotateRightOf', { what: what })}
              onClick={onRotateRight}
            />
            <PillAction icon={Trash2} label={t('viewer.sidebar.deleteWhat', { what: what })} danger onClick={onDelete} />
          </>
        )}
      </div>
    </div>
  );
}

// ---------------------------------------------------------------------------
// Перестановка: порядок страниц как список номеров
// ---------------------------------------------------------------------------

/**
 * Порядок, в котором страницы `moving` стоят подряд, а прочие — как стояли.
 *
 * `index` — место блока среди **оставшихся** страниц, с нуля. Так перенос
 * мышью и «Переместить…» сводятся к одному: мышь даёт щель между исходными
 * страницами (см. `indexOfSlot`), человек — номер, на котором блок окажется.
 */
function movedOrder(total: number, moving: number[], index: number): number[] {
  const set = new Set(moving);
  const rest = Array.from({ length: total }, (_, i) => i + 1).filter((page) => !set.has(page));
  const at = Math.max(0, Math.min(rest.length, index));
  return [...rest.slice(0, at), ...moving, ...rest.slice(at)];
}

/**
 * Место блока среди оставшихся по щели в исходном списке.
 *
 * Щель `slot` — число исходных страниц выше линии вставки. Перенос «в щель
 * сразу под собой» обязан ничего не менять, поэтому считаются только страницы,
 * которые остаются на месте.
 */
function indexOfSlot(moving: number[], slot: number): number {
  const set = new Set(moving);
  let index = 0;
  for (let page = 1; page <= slot; page += 1) if (!set.has(page)) index += 1;
  return index;
}

/** Номера, на которых после перестановки оказались страницы блока. */
function positionsOf(order: number[], moving: number[]): number[] {
  const set = new Set(moving);
  return order.flatMap((page, i) => (set.has(page) ? [i + 1] : []));
}

const isIdentity = (order: number[]) => order.every((page, i) => page === i + 1);

/** Сколько точек нужно протащить, чтобы нажатие стало переносом, а не щелчком. */
const DRAG_THRESHOLD = 5;
/** Полоса у края списка, в которой он прокручивается сам, и наибольший шаг за кадр. */
const EDGE_ZONE = 48;
const EDGE_SPEED = 18;

interface DragGesture {
  /** Страница, за которую взяли. */
  page: number;
  pointerId: number;
  startX: number;
  startY: number;
  x: number;
  y: number;
  /** Порог пройден: это перенос, и щелчок по отпусканию не засчитывается. */
  active: boolean;
  pages: number[];
  slot: number | null;
  frame: number | null;
  /** Снять слушатели окна и остановить прокрутку у края. */
  stop: () => void;
}

/** Ширина эскиза до первого замера — панель шириной по умолчанию, без полосы прокрутки. */
const THUMB_FALLBACK_WIDTH = 176;

/** Промежуток между эскизами — тот же, что давал прежний `space-y-3`. */
const THUMB_GAP = 12;
/** Внутренние поля списка — прежнее `p-3`. */
const THUMB_PAD = 12;
/** Место под номер страницы под картинкой: отступ сверху плюс строка текста. */
const THUMB_LABEL = 22;
/**
 * Сколько страниц рисуем сверху и снизу окна.
 *
 * Запас нужен, чтобы при быстрой прокрутке под окном не было белой полосы:
 * окно пересчитывается на кадр позже, чем прокрутка.
 */
const OVERSCAN = 6;

/**
 * Длинная сторона эскиза в точках экрана при заданной ширине рамки.
 *
 * Ядро вписывает лист в квадрат `max × max`, поэтому у книжного листа ширина
 * выходит меньше `max` — длинная сторона пересчитывается через пропорции.
 */
function thumbnailSide(
  width: number,
  ratio: number,
  geometry: { widthPt: number; heightPt: number } | undefined,
): number {
  const aspect = geometry ? Math.max(geometry.widthPt, geometry.heightPt) / geometry.widthPt : 1;
  return Math.round(width * ratio * aspect);
}

/**
 * Линия вставки — между страницами, а не внутри эскиза.
 *
 * Раньше она жила в узле страницы, и при отборе страниц половина списка не
 * была нарисована: линия появлялась только у тех эскизов, что попали в
 * окно. Теперь лина одна и стоит в зазоре между страницами — там, куда
 * встанет переносимый блок.
 */
function DropLine({ top }: { top: number }) {
  return (
    <div
      aria-hidden
      className="pointer-events-none absolute inset-x-3 z-10 h-0.5 -translate-y-1/2 rounded-full bg-accent shadow-[0_0_0_1px_rgba(96,165,250,0.35)]"
      style={{ top }}
    />
  );
}

function Thumbnails({
  doc,
  scroller,
  resizing,
}: {
  doc: OpenDocument;
  scroller: RefObject<HTMLDivElement | null>;
  /** Панель тянут за край: эскизы растягиваются, новых картинок не просим. */
  resizing: boolean;
}) {
   const { t } = useLang();
  const view = useView();
  const { editInPlace, notify, setTool } = useStore();
  const [menu, setMenu] = useState<{ position: MenuPosition; pages: number[] } | null>(null);
  // Опорная страница для выбора диапазона с Shift — та, с которой начали.
  const [anchor, setAnchor] = useState<number | null>(null);
  // Страница, на которой человек действовал последней. Над ней висит
  // плавающая полоса: повесить её над «какой-то отмеченной» значило бы искать
  // глазами, куда смотреть.
  const [active, setActive] = useState<number | null>(null);
  // «Переместить…» — поле номера над списком, для тех, кто работает с клавиатуры.
  const [moveForm, setMoveForm] = useState<{ pages: number[]; value: string } | null>(null);

  // Перенос мышью. Сам жест живёт в ссылке: движение указателя меняет только
  // её, линию вставки и бирку у курсора. В ядро уходит одна правка — по
  // отпусканию кнопки (см. грабли «Тяжёлую операцию нельзя вешать на движение
  // мыши»). Перерисовка панели на движение — только когда сменилась щель.
  const gesture = useRef<DragGesture | null>(null);
  const [dragging, setDragging] = useState<number[] | null>(null);
  const [dropSlot, setDropSlot] = useState<number | null>(null);
  const list = useRef<HTMLDivElement>(null);
  const ghost = useRef<HTMLDivElement>(null);
  const swallowClick = useRef(false);

  // Виртуализация списка. Эскизов бывает десятки тысяч, а панель показывает
  // два-три десятка: рисуем только видимый кусок.
  //
  // Чтобы он стоял на своих местах, нужна высота каждого эскиза, а она
  // заранее неизвестна — лист бывает и книжный, и альбомный. Поэтому высота
  // меряется по факту, а до замера берётся оценка по пропорциям листа.
  /** Замеры высоты эскизов: страница → высота в точках экрана. */
  const [measured, setMeasured] = useState<Record<number, number>>({});
  /** Прокрутка панели — по ней выбирается окно страниц. */
  const [scrollTop, setScrollTop] = useState(0);
  /** Размер окна панели и место, где в прокрутке начинается список. */
  const [viewport, setViewport] = useState({ height: 0, offset: 0 });
  /** Узлы нарисованных эскизов — за ними следит наблюдатель. */
  const observerRef = useRef<ResizeObserver | null>(null);

  const total = doc.info?.pageCount ?? 0;
  const selected = useMemo(() => new Set(view.selection), [view.selection]);
  const setSelection = view.setSelection;

  // Страница, над которой висит плавающая полоса: та, на которой человек
  // действовал последней. Если её выключили из выделения — берём последнюю
  // отмеченную, иначе полоса повисла бы над страницей, которая к выделению
  // отношения не имеет.
  const barPage =
    moveForm && moveForm.pages.length > 0
      ? moveForm.pages[moveForm.pages.length - 1]
      : active && selected.has(active)
        ? active
        : (view.selection[view.selection.length - 1] ?? null);

  // Смена документа во вкладке обнуляет выделение: «выделено 3, 7, 12» от
  // прошлого файла — это ловушка.
  //
  // А вот на смену **пути** сбрасывать нельзя, хотя раньше было именно так.
  // Путь меняется от каждой правки «на месте», а разметка теперь ложится в
  // документ сама — выделение слетало бы после каждого штриха. Номера страниц
  // при правках сохраняются; исключение — удаление и перестановка, после них
  // достаточно отбросить то, чего больше нет.
  useEffect(() => {
    setSelection([]);
    setAnchor(null);
    setActive(null);
  }, [doc.id, setSelection]);

  useEffect(() => {
    setSelection(view.selection.filter((page) => page <= total));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [total, setSelection]);

  // Прокрутка панели переживает правку «на месте». После неё приходит новый
  // пропуск, адреса всех эскизов меняются, и картинки грузятся заново — а
  // человек, перетащивший сороковую страницу, должен остаться у сороковой.
  // Положение запоминаем по событию прокрутки: оно приходит позже, чем
  // браузер успевает прижать `scrollTop` к изменившемуся списку, и в ссылке
  // к этому времени лежит прежнее. Другой документ во вкладке — не правка.
  const lastScroll = useRef({ id: doc.id, top: 0 });
  useEffect(() => {
    const element = scroller.current;
    if (!element) return;
    let frame = 0;
    const remember = () => {
      lastScroll.current = { id: doc.id, top: element.scrollTop };
      // Окно нарисованных страниц едет за прокруткой. Просим его разом, на
      // кадр: на каждое событие прокрутки список пересобирался бы целиком.
      if (frame === 0) {
        frame = requestAnimationFrame(() => {
          frame = 0;
          setScrollTop(element.scrollTop);
        });
      }
    };
    element.addEventListener('scroll', remember, { passive: true });
    return () => {
      element.removeEventListener('scroll', remember);
      if (frame !== 0) cancelAnimationFrame(frame);
    };
  }, [scroller, doc.id]);
  useLayoutEffect(() => {
    const element = scroller.current;
    const { id, top } = lastScroll.current;
    if (element && id === doc.id && element.scrollTop !== top) element.scrollTop = top;
  }, [doc.pageToken, doc.id, scroller]);

  // Полоса эскизов следует за страницей — см. ниже, где уже известна
  // раскладка списка.

  // Ширина эскиза на экране. Картинку просим ровно под неё в точках экрана:
  // прежние 200 по длинной стороне давали книжному листу 141 точку при
  // рамке в 160, а при масштабе Windows 150 % — вдвое меньше нужного.
  // Ширина меняется, когда появляется полоса прокрутки и когда панель
  // тянут за край, отсюда наблюдатель. Пока тянут, он снят: иначе каждое
  // движение мыши давало бы новые адреса всех видимых эскизов, то есть по
  // растеризации на эскиз. Замер — по отпусканию.
  const pixelRatio = useDevicePixelRatio();
  const [thumbWidth, setThumbWidth] = useState(0);
  const listed = Boolean(doc.pageToken) && total > 0;
  useLayoutEffect(() => {
    const element = list.current;
    if (!listed || !element || resizing) return;
    const measure = () => {
      // Ширина самого списка: поля у него нет, эскизы занимают её целиком.
      // Раньше бралась картинка — но она появляется не сразу, и на первом
      // кадре ширина оставалась запасной.
      if (element.clientWidth > 0) setThumbWidth(element.clientWidth);
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, [listed, resizing]);

  // ---------------------------------------------------------------------------
  // Виртуализация
  // ---------------------------------------------------------------------------

  // Смена документа: прежние замеры и положение панели не годятся.
  useEffect(() => {
    setMeasured({});
    setScrollTop(0);
    const element = scroller.current;
    if (element) element.scrollTop = 0;
  }, [doc.id, scroller]);

  // Размер окна панели: сколько страниц влезло и где в прокрутке начинается
  // список. Смещение нужно, чтобы прокрутка встала на нужную страницу.
  useLayoutEffect(() => {
    const element = scroller.current;
    if (!element) return;
    const measure = () => {
      const box = element.getBoundingClientRect();
      const listBox = list.current?.getBoundingClientRect();
      const offset = listBox ? listBox.top - box.top + element.scrollTop : 0;
      setViewport((prev) =>
        prev.height === element.clientHeight && prev.offset === offset
          ? prev
          : { height: element.clientHeight, offset },
      );
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, [scroller]);

  /** Высота эскиза до замера: картинка по пропорциям листа плюс подпись. */
  const estimate = useCallback(
    (page: number): number => {
      const geometry = doc.info?.pages[page - 1];
      const width = thumbWidth || THUMB_FALLBACK_WIDTH;
      const ratio = geometry ? geometry.heightPt / geometry.widthPt : 842 / 595;
      return Math.round(width * ratio) + THUMB_LABEL;
    },
    [doc.info, thumbWidth],
  );

  /**
   * Раскладка списка: где начинается каждая страница и какой высоты эскиз.
   *
   * Считается целиком, но дёшево: на десять тысяч страниц это десять тысяч
   * сложений, а не десять тысяч узлов в дереве.
   */
  const layout = useMemo(() => {
    const tops: number[] = [];
    const heights: number[] = [];
    let top = 0;
    for (let page = 1; page <= total; page += 1) {
      tops.push(top);
      const height = measured[page] ?? estimate(page);
      heights.push(height);
      top += height + THUMB_GAP;
    }
    return { tops, heights, height: Math.max(0, top - THUMB_GAP) };
  }, [total, measured, estimate]);

  // Раскладку берут и жест переноса, и эффект «следовать за страницей».
  // Они живут дольше одного рендера, поэтому им нужна свежая копия.
  const layoutRef = useRef(layout);
  layoutRef.current = layout;
  const viewportRef = useRef(viewport);
  viewportRef.current = viewport;

  /**
   * Какие страницы попадают в окно.
   *
   * Ищутся двоичным делением: список бывает длинным, а искать приходится на
   * каждом движении мыши при переносе.
   */
  const pages = useMemo(() => {
    const count = layout.tops.length;
    if (count === 0 || viewport.height === 0) return [];
    const top = scrollTop - viewport.offset - THUMB_PAD;
    const bottom = top + viewport.height;
    // Первая страница, чей низ ниже верха окна.
    let lo = 0;
    let hi = count - 1;
    let first = count - 1;
    while (lo <= hi) {
      const mid = (lo + hi) >> 1;
      if (layout.tops[mid] + layout.heights[mid] > top) {
        first = mid;
        hi = mid - 1;
      } else {
        lo = mid + 1;
      }
    }
    // Последняя страница, чей верх выше низа окна.
    let last = first;
    while (last + 1 < count && layout.tops[last + 1] < bottom) last += 1;
    const from = Math.max(0, first - OVERSCAN);
    const to = Math.min(count - 1, last + OVERSCAN);
    const out: number[] = [];
    for (let index = from; index <= to; index += 1) out.push(index + 1);
    return out;
  }, [layout, scrollTop, viewport]);

  /**
   * Замер высоты нарисованных эскизов.
   *
   * Наблюдатель висит на самих эскизах: высота меняется, когда тянут панель
   * за край, — а без замера страницы наезжали бы друг на друга.
   */
  const setItemNode = useCallback((node: HTMLDivElement | null) => {
    if (!node) return;
    const page = Number(node.dataset.page);
    if (!Number.isFinite(page)) return;
    if (!observerRef.current) {
      observerRef.current = new ResizeObserver((entries) => {
        setMeasured((prev) => {
          let next = prev;
          for (const entry of entries) {
            const element = entry.target as HTMLElement;
            const number = Number(element.dataset.page);
            const height = element.getBoundingClientRect().height;
            if (!Number.isFinite(height) || height <= 0) continue;
            if (next[number] === height) continue;
            if (next === prev) next = { ...prev };
            next[number] = height;
          }
          return next === prev ? prev : next;
        });
      });
    }
    observerRef.current.observe(node);
    return () => {
      observerRef.current?.unobserve(node);
    };
  }, []);

  // Полоса эскизов следует за страницей.
  //
  // Без этого на книге в тысячу листов прокрутка в просмотрщике оставляет
  // панель на первой странице: лист на экране есть, а где он — не видно.
  // Страница может быть и не нарисована — тогда ищем её по раскладке.
  useEffect(() => {
    const element = scroller.current;
    if (!element) return;
    const { tops, heights } = layoutRef.current;
    const index = view.page - 1;
    if (index < 0 || index >= tops.length) return;
    const offset = viewportRef.current.offset;
    const top = THUMB_PAD + tops[index];
    const height = heights[index];
    const windowTop = element.scrollTop - offset;
    // Уже виден — не трогаем: иначе панель дёргалась бы сама.
    if (top >= windowTop && top + height <= windowTop + element.clientHeight) return;
    element.scrollTo({
      top: top + offset - (element.clientHeight - height) / 2,
      behavior: 'smooth',
    });
  }, [view.page, doc.id, scroller]);

  // Панель закрыли посреди переноса — слушатели окна снимаем вместе с ней.
  useEffect(() => () => gesture.current?.stop(), []);

  if (!doc.pageToken || total === 0) {
    return (
      <div className="flex items-center justify-center gap-2 py-8 text-[11px] text-faint">
        <Spinner className="h-3.5 w-3.5" />
        {t('viewer.sidebar.preparingThumbnails')}</div>
    );
  }

  const click = (page: number, event: React.MouseEvent) => {
    // Отпустили кнопку после переноса — это не щелчок по странице.
    if (swallowClick.current) {
      swallowClick.current = false;
      return;
    }
    if (event.shiftKey && anchor !== null) {
      const [from, to] = anchor <= page ? [anchor, page] : [page, anchor];
      const range = Array.from({ length: to - from + 1 }, (_, i) => from + i);
      setSelection(event.ctrlKey || event.metaKey ? [...view.selection, ...range] : range);
      setActive(page);
      return;
    }

    if (event.ctrlKey || event.metaKey) {
      setSelection(
        selected.has(page) ? view.selection.filter((n) => n !== page) : [...view.selection, page],
      );
      setAnchor(page);
      setActive(page);
      return;
    }

    setSelection([page]);
    setAnchor(page);
    setActive(page);
    view.requestScroll(page);
  };

  /**
   * Страницы, к которым относится вызванное меню.
   *
   * Правая кнопка по невыделенной странице сначала выделяет её одну — иначе
   * «Удалить» относилось бы к чему-то другому, чем то, на что нажали.
   */
  const targetOf = (page: number): number[] => {
    if (selected.has(page)) {
      setActive(page);
      return view.selection;
    }
    setSelection([page]);
    setAnchor(page);
    setActive(page);
    return [page];
  };

  const rotate = async (pages: number[], angle: number) => {
    const spec = pagesSpec(pages);
    const done = await editInPlace(doc, t('tools.organize.rotateOp'), (source, output) =>
      api.rotatePages(source, angle, spec, 'relative', output),
    );
    if (done) {
      notify({
        kind: 'success',
        title: t('viewer.sidebar.rotated', { spec: spec }),
        detail: t('tools.common.saveToApply'),
      });
    }
  };

  const removePages = async (pages: number[]) => {
    if (pages.length >= total) {
      notify({
        kind: 'error',
        title: t('viewer.sidebar.cannotDeleteAll'),
        detail: t('viewer.sidebar.needOnePage'),
      });
      return;
    }
    const spec = pagesSpec(pages);
    const done = await editInPlace(doc, t('tools.organize.deleteOp'), (source, output) =>
      api.deletePages(source, spec, output),
    );
    if (done) {
      setSelection([]);
      notify({
        kind: 'success',
        title: t('viewer.sidebar.deleted', { spec: spec }),
        detail: t('tools.common.saveToApply'),
      });
    }
  };

  /**
   * Пустой лист сразу за указанной страницей.
   *
   * Отдельной операции для этого в ядре нет и не нужно: перестановка страниц
   * уже умеет всё, а ноль в поле `source` означает «здесь пустой лист».
   * Размер ядро возьмёт у соседа слева.
   */
  const insertBlankAfter = async (page: number) => {
    const plan: PagePlacement[] = [];
    for (let number = 1; number <= total; number += 1) {
      plan.push({ source: number, rotate: 0 });
      if (number === page) plan.push({ source: 0, rotate: 0 });
    }

    const done = await editInPlace(doc, t('viewer.sidebar.insertBlankOp'), (source, output) =>
      api.organizePages(source, plan, output),
    );
    if (done) {
      setSelection([page + 1]);
      notify({
        kind: 'success',
        title: t('viewer.sidebar.blankInsertedAfter', { page: page }),
        detail: t('tools.common.saveToApply'),
      });
    }
  };

  /**
   * Новый порядок страниц — одной правкой «на месте».
   *
   * Перестановку, как и пустой лист, делает `organize_pages`: план — список
   * исходных номеров, и повтор номера в нём означает копию страницы. Отмена —
   * история документа (Ctrl+Z), своей у панели нет.
   */
  const reorder = async (order: number[], after: number[], what: string, title: string) => {
    if (order.length === total && isIdentity(order)) return;
    const plan: PagePlacement[] = order.map((source) => ({ source, rotate: 0 }));
    const done = await editInPlace(doc, what, (source, output) =>
      api.organizePages(source, plan, output),
    );
    if (done) {
      // Выделение едет вместе со страницами: следующее движение — обычно
      // ещё один перенос того же блока.
      setSelection(after);
      setAnchor(after[0] ?? null);
      notify({
        kind: 'success',
        title,
        detail: t('tools.common.saveToApply'),
      });
    }
  };

  const moveTo = (pages: number[], index: number) => {
    const order = movedOrder(total, pages, index);
    const after = positionsOf(order, pages);
    return reorder(
      order,
      after,
      t('viewer.sidebar.reorderOp'),
      pages.length === 1
        ? t('viewer.sidebar.pageMovedTo', { from: pages[0], to: after[0] })
        : t('viewer.sidebar.pagesMoved', { count: pages.length, from: after[0] }),
    );
  };

  /** Копия каждой страницы — сразу за ней. Выделенными становятся копии. */
  const duplicate = (pages: number[]) => {
    const set = new Set(pages);
    const order: number[] = [];
    const after: number[] = [];
    for (let page = 1; page <= total; page += 1) {
      order.push(page);
      if (set.has(page)) {
        order.push(page);
        after.push(order.length);
      }
    }
    return reorder(
      order,
      after,
      t('viewer.sidebar.duplicateOp'),
      pages.length === 1
        ? t('viewer.sidebar.pageDuplicated', { page: pages[0] })
        : t('viewer.sidebar.pagesDuplicated', { count: pages.length }),
    );
  };

  const openMoveForm = (pages: number[]) => {
    const sorted = pages.toSorted((a, b) => a - b);
    setMoveForm({ pages: sorted, value: String(sorted[0]) });
    // Полоса с полем ввода встаёт над последней из перемещаемых страниц —
    // там, где человек только что нажал «Переместить…».
    setActive(sorted[sorted.length - 1]);
  };

  const submitMove = () => {
    if (!moveForm) return;
    const wanted = Number.parseInt(moveForm.value, 10);
    if (!Number.isFinite(wanted)) return;
    const last = total - moveForm.pages.length + 1;
    const position = Math.max(1, Math.min(last, wanted));
    setMoveForm(null);
    void moveTo(moveForm.pages, position - 1);
  };

  /** Щель под указателем: номер последней страницы, чья середина выше него. */
  const slotAt = (y: number): number => {
    const element = list.current;
    if (!element) return 0;
    // Раскладка, а не узлы на экране: страницы за окном нарисованы не все,
    // и по ним щель искать нечего.
    const local = y - element.getBoundingClientRect().top;
    const { tops, heights } = layoutRef.current;
    let lo = 0;
    let hi = tops.length - 1;
    let slot = 0;
    while (lo <= hi) {
      const mid = (lo + hi) >> 1;
      const middle = THUMB_PAD + tops[mid] + heights[mid] / 2;
      if (local > middle) {
        slot = mid + 1;
        lo = mid + 1;
      } else {
        hi = mid - 1;
      }
    }
    return slot;
  };

  const track = (g: DragGesture) => {
    if (ghost.current) ghost.current.style.transform = `translate(${g.x + 14}px, ${g.y + 12}px)`;
    const slot = slotAt(g.y);
    if (slot !== g.slot) {
      g.slot = slot;
      setDropSlot(slot);
    }
  };

  /**
   * Прокрутка у края длинного списка.
   *
   * Идёт по кадрам, а не по движению указателя: человек держит страницу у
   * нижнего края и ждёт, мышь при этом стоит. Скорость растёт к самому краю.
   */
  const autoscroll = (g: DragGesture) => {
    const element = scroller.current;
    if (!element || gesture.current !== g) return;
    const rect = element.getBoundingClientRect();
    let step = 0;
    if (g.y < rect.top + EDGE_ZONE) {
      step = -EDGE_SPEED * Math.min(1, (rect.top + EDGE_ZONE - g.y) / EDGE_ZONE);
    } else if (g.y > rect.bottom - EDGE_ZONE) {
      step = EDGE_SPEED * Math.min(1, (g.y - (rect.bottom - EDGE_ZONE)) / EDGE_ZONE);
    }
    if (step !== 0) {
      element.scrollTop += step;
      track(g);
    }
    g.frame = requestAnimationFrame(() => autoscroll(g));
  };

  /**
   * Перенос — на событиях указателя, а не на HTML5 `draggable`.
   *
   * С `dragDropEnabled` в `tauri.conf.json` (на нём держится бросание файлов
   * в окно) перетаскивание внутри WebView2 забирает Tauri, и `dragover` с
   * `drop` до страницы не доходят. Поэтому же у эскиза `draggable={false}`:
   * родное перетаскивание картинки оборвало бы жест через `pointercancel`.
   */
  const startGesture = (page: number, event: React.PointerEvent) => {
    if (event.button !== 0 || gesture.current) return;
    // За выделенную страницу тянут всё выделение, за прочую — её одну.
    const pages = selected.has(page) ? view.selection.toSorted((a, b) => a - b) : [page];
    const g: DragGesture = {
      page,
      pointerId: event.pointerId,
      startX: event.clientX,
      startY: event.clientY,
      x: event.clientX,
      y: event.clientY,
      active: false,
      pages,
      slot: null,
      frame: null,
      stop: () => undefined,
    };

    const onMove = (e: PointerEvent) => {
      if (e.pointerId !== g.pointerId) return;
      g.x = e.clientX;
      g.y = e.clientY;
      if (!g.active) {
        if (Math.hypot(g.x - g.startX, g.y - g.startY) < DRAG_THRESHOLD) return;
        g.active = true;
        document.body.style.cursor = 'grabbing';
        setDragging(pages);
        g.frame = requestAnimationFrame(() => autoscroll(g));
      }
      track(g);
    };
    const finish = (commit: boolean) => {
      const { active, slot } = g;
      g.stop();
      if (!active) return;
      // Щелчок, который браузер пришлёт следом за отпусканием, — часть жеста.
      swallowClick.current = true;
      window.setTimeout(() => {
        swallowClick.current = false;
      }, 0);
      setDragging(null);
      setDropSlot(null);
      if (commit && slot !== null) void moveTo(pages, indexOfSlot(pages, slot));
    };
    const onUp = (e: PointerEvent) => {
      if (e.pointerId === g.pointerId) finish(true);
    };
    const onCancel = (e: PointerEvent) => {
      if (e.pointerId === g.pointerId) finish(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Escape' || !g.active) return;
      e.preventDefault();
      e.stopPropagation();
      finish(false);
    };

    g.stop = () => {
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
      window.removeEventListener('pointercancel', onCancel);
      window.removeEventListener('keydown', onKey, true);
      if (g.frame !== null) cancelAnimationFrame(g.frame);
      if (g.active) document.body.style.cursor = '';
      g.active = false;
      if (gesture.current === g) gesture.current = null;
    };
    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
    window.addEventListener('pointercancel', onCancel);
    window.addEventListener('keydown', onKey, true);
    gesture.current = g;
  };

  /**
   * Извлечение открывает панель, а не делает всё на месте.
   *
   * У него есть что спросить: формат и разрешение. Выкладывать это в
   * контекстное меню значило бы городить в нём подменю на два уровня; панель
   * с двумя переключателями честнее. Диапазон она подхватит из выделения.
   */
  const openExtract = () => setTool('extract');

  const openMenu = (page: number, event: React.MouseEvent) => {
    event.preventDefault();
    setMenu({ position: { x: event.clientX, y: event.clientY }, pages: targetOf(page) });
  };

  const actions = (pages: number[]): (MenuAction | 'separator')[] => {
    const what = pages.length === 1 ? t('viewer.sidebar.pageWord', { n: pages[0] }) : t('viewer.sidebar.pagesWord', { n: pages.length });
    return [
      {
        id: 'rotate-left',
        label: t('viewer.rotateLeft'),
        icon: RotateCcw,
        onSelect: () => void rotate(pages, -90),
      },
      {
        id: 'rotate-right',
        label: t('viewer.rotateRight'),
        icon: RotateCw,
        onSelect: () => void rotate(pages, 90),
      },
      {
        id: 'insert-blank',
        label: t('viewer.sidebar.blankAfter', { page: pages[pages.length - 1] }),
        icon: FilePlus2,
        onSelect: () => void insertBlankAfter(pages[pages.length - 1]),
      },
      {
        id: 'duplicate',
        label: pages.length === 1 ? t('viewer.duplicate') : t('viewer.sidebar.duplicateWhat', { what: what }),
        icon: Copy,
        onSelect: () => void duplicate(pages),
      },
      {
        id: 'move',
        label: t('viewer.move'),
        icon: ArrowUpDown,
        disabled: pages.length >= total,
        onSelect: () => openMoveForm(pages),
      },
      'separator',
      {
        id: 'extract',
        label: t('viewer.extract'),
        icon: FileDown,
        onSelect: openExtract,
      },
      {
        id: 'crop',
        label: t('viewer.crop'),
        icon: Crop,
        onSelect: () => setTool('crop'),
      },
      {
        id: 'delete',
        label: t('viewer.sidebar.deleteWhat', { what: what }),
        icon: Trash2,
        danger: true,
        onSelect: () => void removePages(pages),
      },
      'separator',
      {
        id: 'select-all',
        label: t('viewer.selectAllPages'),
        icon: Images,
        onSelect: () => setSelection(Array.from({ length: total }, (_, i) => i + 1)),
      },
      {
        id: 'select-none',
        label: t('viewer.clearSelection'),
        icon: XSquare,
        disabled: view.selection.length === 0,
        onSelect: () => setSelection([]),
      },
    ];
  };

  return (
    <>
      {/* Бирка у курсора при переносе: сколько страниц едет. */}
      {dragging && (
        <div
          ref={ghost}
          className="pointer-events-none fixed left-0 top-0 z-50 rounded bg-accent-fill px-1.5 py-0.5 text-[11px] font-medium text-accent-fg shadow-lg"
          style={{
            transform: gesture.current
              ? `translate(${gesture.current.x + 14}px, ${gesture.current.y + 12}px)`
              : undefined,
          }}
        >
          {dragging.length === 1 ? t('viewer.pageNumber', { n: dragging[0] }) : pagesLabel(dragging.length)}
        </div>
      )}

      <div
        ref={list}
        className={clsx('relative', dragging && 'select-none')}
        style={{ height: THUMB_PAD * 2 + layout.height }}
      >
        {/* Список строится по числу страниц, а не по готовым эскизам.
            Раньше ядро растеризовало **весь** документ при открытии и
            присылало сюда пачку base64-строк: на файле в тысячу листов это
            минуты ожидания и сотни мегабайт в куче ради полутора десятков
            картинок, которые помещаются на экран. Теперь каждый эскиз —
            обычный `<img loading="lazy">`, и считается он ровно тогда, когда
            доехал до видимой части панели.

            А теперь и сам список не весь: нарисован только видимый кусок.
            На книге в десять тысяч листов прежний список стоил десятков тысяч
            узлов, и прокрутка вязла. */}
        {dropSlot !== null && (
          <DropLine
            top={
              THUMB_PAD +
              (dropSlot < total
                ? layout.tops[dropSlot] - THUMB_GAP / 2
                : layout.tops[total - 1] + layout.heights[total - 1] + THUMB_GAP / 2)
            }
          />
        )}
        {pages.map((page) => {
          const isCurrent = page === view.page;
          const isSelected = selected.has(page);
          const what =
            view.selection.length > 1 ? t('viewer.sidebar.pagesWord', { n: view.selection.length }) : t('viewer.sidebar.pageWord', { n: page });
          const geometry = doc.info?.pages[page - 1];
          return (
            <div
              key={page}
              data-page={page}
              ref={setItemNode}
              style={{ top: THUMB_PAD + layout.tops[page - 1] }}
              className={clsx('group absolute inset-x-3', dragging?.includes(page) && 'opacity-40')}
            >
              <button
                type="button"
                onClick={(event) => click(page, event)}
                onContextMenu={(event) => openMenu(page, event)}
                onPointerDown={(event) => startGesture(page, event)}
                onDragStart={(event) => event.preventDefault()}
                className="block w-full"
              >
                <div
                  className={clsx(
                    'overflow-hidden rounded-md border-2 bg-white transition-colors',
                    isSelected
                      ? 'border-accent-line ring-2 ring-accent/60'
                      : isCurrent
                        ? 'border-accent'
                        : 'border-line group-hover:border-line-strong',
                  )}
                >
                  {/* Пропорции — у геометрии документа: до прихода картинки
                      место под неё должно быть уже занято, иначе панель
                      дёргалась бы на каждой подгрузке, а `loading="lazy"`
                      считал бы видимым сразу всё. */}
                  <div
                    className="relative"
                    style={{
                      aspectRatio: geometry
                        ? `${geometry.widthPt} / ${geometry.heightPt}`
                        : '595 / 842',
                    }}
                  >
                    <SwapImage
                      src={thumbnailUrl(
                        doc.pageToken!,
                        page,
                        thumbnailSide(thumbWidth || THUMB_FALLBACK_WIDTH, pixelRatio, geometry),
                      )}
                      alt={t('viewer.pageNumber', { n: page })}
                      // Смена документа: прежний эскиз — уже чужая книга, и
                      // держать его до загрузки нового нельзя.
                      documentKey={doc.id}
                    />
                  </div>
                </div>
                <div className="mt-1 flex items-center justify-center gap-1.5">
                  <span
                    className={clsx(
                      'text-[11px] tabular-nums',
                      isSelected || isCurrent ? 'font-semibold text-accent-soft-fg' : 'text-muted',
                    )}
                  >
                    {page}
                  </span>
                  {/* Метка скана — только когда текста точно нет. `null`
                      означает «не удалось определить»: такую страницу
                      нельзя назвать сканом. */}
                  {geometry?.hasText === false && (
                    <Tooltip label={t('viewer.noTextLayerHint')}>
                      <span className="h-1.5 w-1.5 rounded-full bg-accent" />
                    </Tooltip>
                  )}
                </div>
              </button>

              {/* Плавающая полоса над выделенными страницами.

                  Действия живут здесь, а не в общей полосе над списком: полоса
                  появляется только при выделении и стоит там, где человек
                  смотрит, — над самими отмеченными страницами. Всё, что в ней,
                  относится ко всему выделению сразу.

                  Наведённые действия убраны: одно и то же в двух местах —
                  это ровно тот случай, когда человек не понимает, какое из
                  двух мест главное. */}
              {page === barPage && !dragging && (
                <SelectionBar
                  count={view.selection.length}
                  what={what}
                  onRotateLeft={() => void rotate(view.selection, -90)}
                  onRotateRight={() => void rotate(view.selection, 90)}
                  onDelete={() => void removePages(view.selection)}
                  move={
                    moveForm ? (
                      <form
                        className="flex items-center gap-1"
                        onSubmit={(event) => {
                          event.preventDefault();
                          submitMove();
                        }}
                      >
                        <input
                          aria-label={
                            moveForm.pages.length === 1
                              ? t('viewer.sidebar.moveToPlace', { page: moveForm.pages[0] })
                              : t('viewer.sidebar.moveFromPlace', { what: pagesLabel(moveForm.pages.length) })
                          }
                          type="number"
                          autoFocus
                          min={1}
                          max={total - moveForm.pages.length + 1}
                          value={moveForm.value}
                          onChange={(event) => setMoveForm({ ...moveForm, value: event.target.value })}
                          onKeyDown={(event) => {
                            if (event.key === 'Escape') {
                              event.preventDefault();
                              event.stopPropagation();
                              setMoveForm(null);
                            }
                          }}
                          className="w-12 rounded border border-line-input bg-base px-1 py-0.5 text-[11px] tabular-nums text-primary focus-visible:border-accent focus-visible:outline-none"
                        />
                        <PillAction icon={ArrowUpDown} label={t('viewer.moveAction')} onClick={submitMove} />
                        <PillAction icon={XSquare} label={t('common.cancel')} onClick={() => setMoveForm(null)} />
                      </form>
                    ) : undefined
                  }
                />
              )}
            </div>
          );
        })}
      </div>

      {menu && (
        <ContextMenu
          position={menu.position}
          actions={actions(menu.pages)}
          onClose={() => setMenu(null)}
        />
      )}
    </>
  );
}

// ---------------------------------------------------------------------------
// Оглавление
// ---------------------------------------------------------------------------

function OutlineTree({ doc }: { doc: OpenDocument }) {
   const { t } = useLang();
  const view = useView();
  const { sourceOf } = useStore();
  const [nodes, setNodes] = useState<OutlineNode[] | null>(null);
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    setNodes(null);
    setFailed(false);
    api
      .documentOutline(sourceOf(doc))
      .then(setNodes)
      .catch(() => setFailed(true));
  }, [doc.path, doc.password, sourceOf, doc]);

  if (failed) {
    return <p className="p-4 text-[11px] text-faint">{t('viewer.outlineFailed')}</p>;
  }
  if (!nodes) {
    return (
      <div className="flex items-center justify-center gap-2 py-8 text-[11px] text-faint">
        <Spinner className="h-3.5 w-3.5" />
        {t('viewer.readingOutline')}</div>
    );
  }
  if (nodes.length === 0) {
    return (
      <p className="p-4 text-[11px] leading-relaxed text-faint">
        {t('viewer.noBookmarks')}</p>
    );
  }

  const render = (list: OutlineNode[], depth: number): React.ReactNode =>
    list.map((node, index) => (
      <div key={`${depth}-${index}-${node.title}`}>
        <button
          type="button"
          onClick={() => node.page && view.requestScroll(node.page)}
          disabled={!node.page}
          style={{ paddingLeft: 12 + depth * 12 }}
          className={clsx(
            'flex w-full items-baseline gap-2 py-1 pr-2 text-left text-[11px] transition-colors',
            node.page
              ? 'text-secondary hover:bg-panel hover:text-primary'
              : 'cursor-default text-faint',
          )}
        >
          <span className="min-w-0 flex-1 truncate">{node.title}</span>
          {node.page && <span className="shrink-0 tabular-nums text-faint">{node.page}</span>}
        </button>
        {node.children.length > 0 && render(node.children, depth + 1)}
      </div>
    ));

  return <div className="py-2">{render(nodes, 0)}</div>;
}

// ---------------------------------------------------------------------------

/** Ширина панели по умолчанию — прежняя `w-52`. */
const SIDEBAR_DEFAULT = 208;
const SIDEBAR_MIN = 160;
const SIDEBAR_MAX = 480;
const SIDEBAR_KEY = 'marinpdf.sidebar-width.v1';

const clampWidth = (width: number) =>
  Math.round(Math.min(SIDEBAR_MAX, Math.max(SIDEBAR_MIN, width)));

/**
 * Ширина из прошлого запуска.
 *
 * Хранится у себя, рядом с кодом, как папка последнего диалога в
 * `api/client.ts`: это привычка окна, а не настройка из окна настроек.
 */
function loadWidth(): number {
  try {
    const value = Number(window.localStorage.getItem(SIDEBAR_KEY));
    return Number.isFinite(value) && value > 0 ? clampWidth(value) : SIDEBAR_DEFAULT;
  } catch {
    return SIDEBAR_DEFAULT;
  }
}

function saveWidth(width: number) {
  try {
    window.localStorage.setItem(SIDEBAR_KEY, String(width));
  } catch {
    // Приватный режим или полное хранилище — ширина просто не переживёт
    // перезапуск.
  }
}

// ---------------------------------------------------------------------------
// Свойства документа
// ---------------------------------------------------------------------------
//
// Кнопка «Свойства документа» стоит в полосе рядом с эскизами и оглавлением,
// поэтому и открывать должна здесь же. Раньше она включала отдельную колонку
// справа: выходило, что активны сразу два пункта — эскизы и свойства, — а
// левая панель к свойствам отношения не имела. Той колонки больше нет, и
// разметка ниже — единственное место, где свойства показываются.

/** Строка «подпись — значение»; пустое значение не показываем вовсе. */
function Row({ label, value }: { label: string; value: React.ReactNode }) {
  if (value === null || value === undefined || value === '') return null;
  return (
    <div className="flex items-baseline justify-between gap-3 border-b border-line py-1.5 last:border-b-0">
      <span className="shrink-0 text-[11px] text-muted">{label}</span>
      <span className="min-w-0 break-words text-right text-[11px] text-primary">{value}</span>
    </div>
  );
}

/** Признак документа: значок с подписью и пояснением по наведению. */
function Flag({
  on,
  icon: Icon,
  label,
  hint,
}: {
  on: boolean;
  icon: typeof Tag;
  label: string;
  hint: string;
}) {
  return (
    <Tooltip label={hint} className="block">
      <div
        className={clsx(
          'flex items-center gap-2 rounded-lg border px-2.5 py-1.5',
          on ? 'border-line-mid bg-panel/60 text-primary' : 'border-line text-faint',
        )}
      >
        <Icon className="h-3.5 w-3.5 shrink-0" />
        <span className="text-[11px]">{label}</span>
      </div>
    </Tooltip>
  );
}

/** Дата из PDF приходит в формате `D:20240131120000+03'00'`. */
function formatPdfDate(value: string | null): string | null {
  if (!value) return null;
  const match = /^D?:?(\d{4})(\d{2})?(\d{2})?(\d{2})?(\d{2})?/.exec(value.trim());
  if (!match) return value;
  const [, year, month = '01', day = '01', hour, minute] = match;
  const date = `${day}.${month}.${year}`;
  return hour ? `${date}, ${hour}:${minute ?? '00'}` : date;
}

/**
 * Свойства открытого документа: имя, признаки, размер и метаданные.
 *
 * `info` может ещё не прийти — документ в это время читается ядром.
 */
function Properties({ info, path }: { info?: DocumentInfo; path: string }) {
   const { t } = useLang();
  const { notify } = useStore();
  if (!info) {
    return (
      <p className="p-4 text-[11px] leading-relaxed text-faint">
        {t('viewer.stillLoading')}</p>
    );
  }
  return (
    <div className="p-3">
      <div className="mb-3 flex items-start gap-2">
        <FileText className="mt-0.5 h-4 w-4 shrink-0 text-accent-soft-fg" />
        <div className="min-w-0">
          <p className="break-words text-xs font-medium text-primary">{info.fileName}</p>
          <button
            type="button"
            onClick={() => revealFile(path, notify)}
            className="mt-0.5 text-[10px] text-accent-soft-fg hover:underline"
          >
            {t('viewer.showInFolder')}</button>
        </div>
      </div>
      <div className="mb-4 grid grid-cols-2 gap-1.5">
        <Flag
          on={info.encrypted}
          icon={KeyRound}
          label={info.encrypted ? t('viewer.protected') : t('viewer.noPassword')}
          hint={t('viewer.encryptionHint')}
        />
        <Flag
          on={info.hasFormFields}
          icon={Layers}
          label={t('viewer.forms')}
          hint={t('viewer.formsHint')}
        />
        <Flag
          on={info.hasEmbeddedFiles}
          icon={Paperclip}
          label={t('viewer.attachments')}
          hint={t('viewer.attachmentsHint')}
        />
        {/* Обход страниц мог остаться неполным — тогда процент «скана» был бы
            неправдой, и показывать его незачем. */}
        <Flag
          on={info.scannedRatio !== null && info.scannedRatio > 0}
          icon={ScanText}
          label={
            info.scannedRatio === null
              ? t('viewer.textLayerUnknown')
              : info.scannedRatio > 0
                ? t('viewer.scannedPercent', { percent: Math.round(info.scannedRatio * 100) })
                : t('viewer.textLayer')
          }
          hint={t('viewer.textLayerHint')}
        />
      </div>
      <div className="mb-4">
        <Row label={t('tools.common.pageCount')} value={pagesLabel(info.pageCount)} />
        <Row label={t('common.size')} value={formatBytes(info.sizeBytes)} />
        <Row label={t('viewer.pdfVersion')} value={info.pdfVersion} />
        <Row
          label={t('viewer.pageSize')}
          value={
            info.pages[0]
              ? t('viewer.pageSizePt', { w: Math.round(info.pages[0].widthPt), h: Math.round(info.pages[0].heightPt) })
              : null
          }
        />
      </div>
      <p className="mb-1.5 text-[10px] uppercase tracking-wider text-faint">{t('viewer.details')}</p>
      <div className="mb-4">
        <Row label={t('viewer.title')} value={info.title} />
        <Row label={t('viewer.author')} value={info.author} />
        <Row label={t('viewer.subject')} value={info.subject} />
        <Row label={t('viewer.keywords')} value={info.keywords} />
        <Row label={t('viewer.creator')} value={info.creator} />
        <Row label={t('viewer.producer')} value={info.producer} />
        <Row label={t('viewer.created')} value={formatPdfDate(info.creationDate)} />
        <Row label={t('viewer.modified')} value={formatPdfDate(info.modificationDate)} />
      </div>
      {!info.title && !info.author && !info.creator && (
        <p className="text-[11px] leading-relaxed text-faint">
          {t('viewer.emptyMetadata')}</p>
      )}
    </div>
  );
}

/** Что открыто в панели: два режима из состояния просмотра и свойства. */
type PanelMode = SidebarMode | 'properties';

export function LeftSidebar({ doc }: { doc: OpenDocument | null }) {
   const { t } = useLang();
  const view = useView();
  const scroller = useRef<HTMLDivElement>(null);
  const aside = useRef<HTMLElement>(null);
  const [width, setWidth] = useState(loadWidth);
  const [resizing, setResizing] = useState(false);
  // Свойства живут в этой же панели, а не отдельной колонкой справа: кнопка
  // стоит рядом с эскизами и оглавлением, значит и открывать должна здесь же.
  // Поэтому режимов три, а состояние свойств — местное.
  const [properties, setProperties] = useState(false);
  // Панель выезжает по шкале, как панель инструмента: пока колонка доезжает,
  // содержимое остаётся прежним. Подсветка кнопок идёт по `panel`, а не по
  // `view.sidebar`: пока панель уезжает, её пункт остаётся активным — ровно
  // один, тот, что открыт.
  const { shown: panel, visible } = useSlide<PanelMode>(properties ? 'properties' : view.sidebar);
  const drag = useRef<{ pointerId: number; startX: number; startWidth: number; width: number } | null>(
    null,
  );

  // Открыть эскизы или оглавление: свойства при этом закрываются, чтобы
  // активным остался один пункт.
  const toggle = (mode: Exclude<SidebarMode, null>) => {
    setProperties(false);
    view.setSidebar(view.sidebar === mode ? null : mode);
  };

  const toggleProperties = () => {
    if (properties) {
      setProperties(false);
      return;
    }
    view.setSidebar(null);
    setProperties(true);
  };

  const close = () => {
    setProperties(false);
    view.setSidebar(null);
  };

  // Свойства, запрошенные не из этой полосы (пункт контекстного меню на
  // листе), открываются здесь же: отдельной колонки для них нет, а запрос
  // снимается, чтобы не сработать ещё раз.
  // Из `view` берём только три поля: сам объект пересоздаётся на каждом кадре
  // зума, и в зависимостях он гонял бы эффект по кругу.
  const { propertiesRequested, setPropertiesRequested, setSidebar } = view;
  useEffect(() => {
    if (!propertiesRequested) return;
    setPropertiesRequested(false);
    setSidebar(null);
    setProperties(true);
  }, [propertiesRequested, setPropertiesRequested, setSidebar]);

  const commitWidth = (next: number) => {
    const value = clampWidth(next);
    setWidth(value);
    saveWidth(value);
  };

  // Ширину во время перетаскивания ставим прямо в стиль, мимо React: панель
  // с сотней эскизов не должна перерисовываться на каждое движение мыши.
  // Состояние и хранилище — по отпусканию.
  const onResizeDown = (event: React.PointerEvent<HTMLDivElement>) => {
    if (event.button !== 0) return;
    event.preventDefault();
    event.currentTarget.setPointerCapture(event.pointerId);
    drag.current = {
      pointerId: event.pointerId,
      startX: event.clientX,
      startWidth: width,
      width,
    };
    document.body.style.cursor = 'col-resize';
    setResizing(true);
  };
  const onResizeMove = (event: React.PointerEvent<HTMLDivElement>) => {
    const state = drag.current;
    if (!state || event.pointerId !== state.pointerId) return;
    state.width = clampWidth(state.startWidth + event.clientX - state.startX);
    if (aside.current) aside.current.style.width = `${state.width}px`;
  };
  const onResizeEnd = (event: React.PointerEvent<HTMLDivElement>) => {
    const state = drag.current;
    if (!state || event.pointerId !== state.pointerId) return;
    drag.current = null;
    document.body.style.cursor = '';
    commitWidth(state.width);
    setResizing(false);
  };
  // С клавиатуры — шагом в эскиз-другой; Home возвращает ширину по умолчанию.
  const onResizeKey = (event: React.KeyboardEvent<HTMLDivElement>) => {
    const step = event.shiftKey ? 64 : 16;
    if (event.key === 'ArrowLeft') commitWidth(width - step);
    else if (event.key === 'ArrowRight') commitWidth(width + step);
    else if (event.key === 'Home') commitWidth(SIDEBAR_DEFAULT);
    else return;
    event.preventDefault();
  };

  return (
    <div className="flex shrink-0 border-r border-line bg-sunken">
      <div className="flex w-12 shrink-0 flex-col items-center gap-1 py-2">
        <RailButton
          icon={Images}
          label={t('viewer.thumbnails')}
          active={panel === 'thumbnails'}
          onClick={() => toggle('thumbnails')}
        />
        <RailButton
          icon={List}
          label={t('viewer.outlineAndBookmarks')}
          active={panel === 'outline'}
          onClick={() => toggle('outline')}
        />
        {/* Свойства — рядом с эскизами и оглавлением: это панель слева, а не
            кнопка в строке состояния, где она стояла рядом с масштабом и
            терялась среди прочих. */}
        <RailButton
          icon={Info}
          label={t('viewer.documentProperties')}
          active={panel === 'properties'}
          onClick={toggleProperties}
        />
        {/* Пока панель доезжает, кнопка остаётся на месте: иначе она исчезла
            бы раньше самой панели. */}
        {panel && (
          <RailButton
            icon={PanelLeftClose}
            label={t('viewer.collapsePanel')}
            active={false}
            onClick={close}
          />
        )}
      </div>

      {/* Панель живёт в колонке сетки: ширина едет по шкале, как у панели
          инструмента. Раньше колонка появлялась рывком, и лист дёргался. */}
      <div
        className="grid shrink-0 transition-[grid-template-columns] duration-[var(--duration-base)] ease-[var(--ease-out)]"
        style={{ gridTemplateColumns: visible ? 'minmax(0, 1fr)' : 'minmax(0, 0fr)' }}
      >
        <div className="flex min-w-0 overflow-hidden">
          {panel && (
            <aside
              ref={aside}
              className={clsx(
                'relative flex shrink-0 flex-col border-l border-line',
                resizing && 'select-none',
              )}
              style={{ width }}
            >
              <div className="flex h-8 shrink-0 items-center justify-between border-b border-line px-3">
                <span className="truncate text-[11px] font-semibold uppercase tracking-wider text-muted">
                  {panel === 'thumbnails'
                    ? t('common.pages')
                    : panel === 'outline'
                      ? t('viewer.outline')
                      : t('viewer.documentProperties')}
                </span>
                {doc?.info && panel === 'thumbnails' && (
                  <span className="text-[11px] text-faint">{doc.info.pageCount}</span>
                )}
              </div>

              <div ref={scroller} className="flex-1 overflow-y-auto">
                {!doc ? (
                  <p className="p-4 text-[11px] text-faint">{t('viewer.noDocument')}</p>
                ) : panel === 'thumbnails' ? (
                  <Thumbnails doc={doc} scroller={scroller} resizing={resizing} />
                ) : panel === 'outline' ? (
                  <OutlineTree doc={doc} />
                ) : (
                  <Properties info={doc.info} path={doc.originalPath} />
                )}
              </div>

              {/* Ползунок ширины — по правому краю панели, на шов с листом.
                  Двойной щелчок — ширина по умолчанию. */}
              <div
                role="separator"
                aria-orientation="vertical"
                aria-label={t('viewer.panelWidth')}
                aria-valuemin={SIDEBAR_MIN}
                aria-valuemax={SIDEBAR_MAX}
                aria-valuenow={width}
                tabIndex={0}
                title={t('ui.panelWidth.hint')}
                onPointerDown={onResizeDown}
                onPointerMove={onResizeMove}
                onPointerUp={onResizeEnd}
                onPointerCancel={onResizeEnd}
                onDoubleClick={() => commitWidth(SIDEBAR_DEFAULT)}
                onKeyDown={onResizeKey}
                className={clsx(
                  'absolute inset-y-0 -right-[3px] z-20 w-[5px] cursor-col-resize touch-none transition-colors',
                  'hover:bg-accent/50 focus-visible:bg-accent/50 focus-visible:outline-none',
                  resizing && 'bg-accent/60',
                )}
              />
            </aside>
          )}
        </div>
      </div>
    </div>
  );
}
