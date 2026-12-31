/**
 * Органайзер страниц — просторное окно поверх просмотрщика, где видны все
 * страницы документа.
 *
 * ## Зачем окно, а не панель
 *
 * В узкой полосе слева видно три-четыре эскиза, а на большом документе нужна
 * вся картина. Здесь сетка занимает почти весь экран, карточки крупные, а
 * операции — групповые.
 *
 * ## Как устроено
 *
 * * **Сетка виртуализирована по рядам** (`@tanstack/react-virtual`). На
 *   документе в пятьсот страниц в DOM живёт только то, что видно, плюс два ряда
 *   запаса. Ушедшие за край ряды снимаются вместе с картинками, а ядру
 *   сообщается, какие страницы сейчас на экране, — очередь отрисовки разбирает
 *   их первыми.
 * * **Перенос — `@dnd-kit/sortable`** с `rectSortingStrategy`. В контекст
 *   сортировки переданы все страницы: у невидимых карточек нет замера, и
 *   стратегия их не трогает, зато индексы не скачут при прокрутке.
 * * **Группа переносится блоком.** За выделенную карточку тянут всё выделение,
 *   а место вставки считается по щели между карточками.
 * * **Все правки — «на месте»**: `editInPlace` пишет новый временный файл, а
 *   история документа (`Ctrl+Z`) их отменяет.
 */

import clsx from 'clsx';
import {
  DndContext,
  DragOverlay,
  MeasuringStrategy,
  PointerSensor,
  closestCenter,
  useSensor,
  useSensors,
  type Announcements,
  type DragEndEvent,
  type DragMoveEvent,
  type DragStartEvent,
  type ScreenReaderInstructions,
} from '@dnd-kit/core';
import { SortableContext, rectSortingStrategy } from '@dnd-kit/sortable';
import { useVirtualizer } from '@tanstack/react-virtual';
import {
  Copy,
  FileDown,
  FilePlus2,
  FileUp,
  LayoutGrid,
  Minus,
  Plus,
  Redo2,
  RotateCcw,
  RotateCw,
  Trash2,
  Undo2,
  X,
  type LucideIcon,
} from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { createPortal } from 'react-dom';

import * as api from '../../api/client';
import { thumbnailUrl } from '../../api/pages';
import type { OpOutcome, PagePlacement, SourceRef } from '../../api/types';
import { isTypingTarget, letterOf } from '../../app/hotkeys';
import { pushModal } from '../../app/modals';
import { useStore } from '../../app/store';
import { useDevicePixelRatio, useView } from '../../app/view';
import { ContextMenu, type MenuAction } from '../ContextMenu';
import { SwapImage } from '../SwapImage';
import { IconButton, Spinner, Tooltip, pagesSpec, useFocusTrap } from '../ui';
import { ExtractDialog, type ExtractOptions } from './ExtractDialog';
import { PageCard, type PagePick } from './PageCard';
import { PagePreview } from './PagePreview';
import {
  cardWidthFor,
  evenPages,
  gridLayout,
  identityPages,
  indexOfSlot,
  isIdentity,
  movedOrder,
  normalizeRotation,
  oddPages,
  parsePageSpec,
  positionsOf,
  sortedUnique,
  thumbHeight,
  thumbSide,
  type PageMeta,
} from './model';
import { useLang } from '../../lang/react';
import { t as translate } from '../../lang/core';

// ---------------------------------------------------------------------------
// Размеры сетки
// ---------------------------------------------------------------------------

/** Промежуток между карточками и между рядами. */
const GAP = 16;
/** Внутренние поля сетки: в них живут кнопки вставки у краёв. */
const PAD = 16;
/** Ширина карточки при масштабе 100 %. */
const CARD_BASE = 190;
/** Масштаб миниатюр в процентах: от и до, шаг кнопок и шаг ползунка. */
const SCALE_MIN = 50;
const SCALE_MAX = 200;
const SCALE_STEP = 10;
const SCALE_SLIDER_STEP = 1;
const SCALE_DEFAULT = 100;
/** Сколько колонок показываем, пока ширина сцены ещё не измерена. */
const COLUMNS_FALLBACK = 4;
/** Место под номером страницы и бейджами. */
const LABEL_HEIGHT = 26;
/** Сколько рядов рисуем сверху и снизу окна. */
const OVERSCAN = 2;
/** Сколько точек нужно протянуть, чтобы нажатие стало рамкой выделения. */
const MARQUEE_THRESHOLD = 5;

const SCALE_KEY = 'marinpdf.organizer.scale';

/** Масштаб миниатюр из прошлого сеанса. */
function readScale(): number {
  try {
    const raw = Number(window.localStorage.getItem(SCALE_KEY));
    if (Number.isFinite(raw) && raw >= SCALE_MIN && raw <= SCALE_MAX) return raw;
  } catch {
    // Хранилище недоступно — берём масштаб по умолчанию.
  }
  return SCALE_DEFAULT;
}

interface DragState {
  /** Страницы, которые переносятся блоком. */
  pages: number[];
  /** Карточка, за которую взяли: её показывает `DragOverlay`. */
  lead: number;
  /** Щель вставки: число исходных страниц выше линии. `null` — ещё не выбрана. */
  slot: number | null;
}

interface Box {
  x0: number;
  y0: number;
  x1: number;
  y1: number;
}

interface InsertMenu {
  x: number;
  y: number;
  /** Страница, за которой встанет новая. */
  after: number;
}

/** Что слышит программа чтения с экрана во время переноса. */
const ANNOUNCEMENTS: Announcements = {
  onDragStart: ({ active }) => translate('viewer.organizer.picked', { page: active.id }),
  onDragOver: ({ active, over }) =>
    over
      ? translate('viewer.organizer.overPage', { page: active.id, over: over.id })
      : translate('viewer.organizer.notOver', { page: active.id }),
  onDragEnd: ({ active, over }) =>
    over ? translate('viewer.organizer.dropped', { page: active.id }) : translate('viewer.organizer.droppedNoMove', { page: active.id }),
  onDragCancel: ({ active }) => translate('viewer.organizer.moveCancelled', { page: active.id }),
};

const SCREEN_READER: ScreenReaderInstructions = {
  draggable:
    translate('viewer.organizer.dragHint'),
};

// ---------------------------------------------------------------------------
// Мелкие кнопки окна
// ---------------------------------------------------------------------------

function Chip({
  children,
  onClick,
  disabled,
  type = 'button',
}: {
  children: ReactNode;
  onClick?: () => void;
  disabled?: boolean;
  type?: 'button' | 'submit';
}) {
  return (
    <button
      type={type}
      onClick={onClick}
      disabled={disabled}
      className={clsx(
        'rounded-md border px-2 py-1 text-[11px] transition-colors',
        disabled
          ? 'cursor-not-allowed border-transparent text-disabled'
          : 'border-line-mid bg-base text-secondary hover:bg-raised hover:text-primary',
      )}
    >
      {children}
    </button>
  );
}

function ToolButton({
  icon: Icon,
  label,
  hint,
  onClick,
  disabled,
  danger,
}: {
  icon: LucideIcon;
  label: string;
  /** Пояснение в подсказке: сочетание клавиш или условие. */
  hint?: string;
  onClick: () => void;
  disabled?: boolean;
  danger?: boolean;
}) {
  return (
    <Tooltip label={hint ? `${label} — ${hint}` : label} side="bottom">
      <button
        type="button"
        aria-label={label}
        onClick={onClick}
        disabled={disabled}
        className={clsx(
          'flex items-center gap-1.5 rounded-md border border-transparent px-2 py-1 text-xs transition-colors',
          disabled
            ? 'cursor-not-allowed text-disabled'
            : danger
              ? 'text-danger-fg hover:border-danger-line hover:bg-danger-soft'
              : 'text-secondary hover:border-line-mid hover:bg-raised hover:text-primary',
        )}
      >
        <Icon className="h-3.5 w-3.5" />
        <span>{label}</span>
      </button>
    </Tooltip>
  );
}

// ---------------------------------------------------------------------------
// Окно
// ---------------------------------------------------------------------------

export function PageOrganizer({ open, onClose }: { open: boolean; onClose: () => void }) {
   const { t } = useLang();
  const { documents, active, editInPlace, undoEdit, redoEdit, notify, openFiles, runTask, sourceOf, busy } =
    useStore();
  const view = useView();
  const pixelRatio = useDevicePixelRatio();

  // Окно работает с тем документом, который был активен в момент открытия:
  // извлечение может открыть результат новой вкладкой, и окно не должно
  // перескочить на неё.
  const [docId, setDocId] = useState<string | null>(null);
  const wasOpen = useRef(false);
  useEffect(() => {
    if (open && !wasOpen.current) setDocId(active?.id ?? null);
    wasOpen.current = open;
  }, [open, active?.id]);
  const doc = useMemo(
    () => documents.find((item) => item.id === docId) ?? null,
    [documents, docId],
  );

  const total = doc?.info?.pageCount ?? 0;
  const geometry = doc?.info?.pages;
  const token = doc?.pageToken;

  const [pages, setPages] = useState<PageMeta[]>([]);
  const [selection, setSelection] = useState<number[]>([]);
  const [anchor, setAnchor] = useState<number | null>(null);
  const [scale, setScale] = useState(readScale);
  const [stageWidth, setStageWidth] = useState(0);
  const [drag, setDrag] = useState<DragState | null>(null);
  const [preview, setPreview] = useState<number | null>(null);
  const [extractOpen, setExtractOpen] = useState(false);
  const [insertMenu, setInsertMenu] = useState<InsertMenu | null>(null);
  const [marquee, setMarquee] = useState<Box | null>(null);
  const [rangeText, setRangeText] = useState('');
  const [rangeError, setRangeError] = useState<string | null>(null);

  const dialogRef = useRef<HTMLDivElement>(null);
  // Фокус держится внутри окна и возвращается туда, откуда его открыли: под
  // подложку он уходить не должен, а после закрытия работа начиналась бы
  // сначала от края экрана.
  //
  // Документ закрыли, а окно ещё стоит: ловушку надо снять, иначе она держала
  // бы фокус в уже отсоединённой карточке.
  useFocusTrap(dialogRef, open && doc !== null);
  const scrollRef = useRef<HTMLDivElement>(null);
  /** Наблюдатель за шириной окна: он переживает перемонтирование сетки. */
  const sceneObserver = useRef<ResizeObserver | null>(null);
  const gridRef = useRef<HTMLDivElement>(null);
  const insertRef = useRef<HTMLDivElement>(null);
  const dragRef = useRef<DragState | null>(null);
  const justDragged = useRef(false);
  /** Страница, которую надо удержать на экране после смены масштаба. */
  const zoomAnchor = useRef<number | null>(null);
  /** Сколько правок окна сейчас в работе: чужие изменения документа в это время не сбрасывают состояние. */
  const opInFlight = useRef(0);
  const synced = useRef<{ id: string; path: string } | null>(null);
  const undoStack = useRef<PageMeta[][]>([]);
  const redoStack = useRef<PageMeta[][]>([]);
  const pagesRef = useRef(pages);
  pagesRef.current = pages;
  const selectionRef = useRef(selection);
  selectionRef.current = selection;
  const docRef = useRef(doc);
  docRef.current = doc;

  // ---------------------------------------------------------------------
  // Состояние страниц против документа
  // ---------------------------------------------------------------------

  useEffect(() => {
    if (!doc) {
      synced.current = null;
      setPages([]);
      setSelection([]);
      setAnchor(null);
      return;
    }
    const count = doc.info?.pageCount ?? 0;
    const known = synced.current;
    if (!known || known.id !== doc.id) {
      // Другой документ: прежние метаданные к нему не относятся.
      synced.current = { id: doc.id, path: doc.path };
      undoStack.current = [];
      redoStack.current = [];
      setPages(identityPages(count));
      setSelection([]);
      setAnchor(null);
      return;
    }
    if (known.path !== doc.path) {
      known.path = doc.path;
      // Документ изменился не из этого окна (отмена задела то, что было сделано
      // раньше): метаданные страниц больше его не описывают.
      if (opInFlight.current === 0) setPages(identityPages(count));
    }
    if (opInFlight.current === 0) {
      setPages((prev) => (prev.length === count ? prev : identityPages(count)));
      setSelection((prev) => (prev.every((page) => page <= count) ? prev : prev.filter((page) => page <= count)));
    }
  }, [doc]);

  // ---------------------------------------------------------------------
  // Сетка: колонки, высоты рядов, виртуализация
  // ---------------------------------------------------------------------

  /**
   * Ширина сцены: сколько места есть под сетку.
   *
   * Меряем сам элемент, а не флаг окна: сетка появляется позже, чем
   * открылось окно (документ приходит отдельным эффектом), и замер по
   * флагу проходил мимо — сетка навсегда оставалась на запасных четырёх
   * колонках, прижатых к левому краю.
   */
  const attachScroll = useCallback((node: HTMLDivElement | null) => {
    sceneObserver.current?.disconnect();
    sceneObserver.current = null;
    scrollRef.current = node;
    if (!node) {
      setStageWidth(0);
      return;
    }
    const measure = () => setStageWidth(node.clientWidth - PAD * 2);
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(node);
    sceneObserver.current = observer;
  }, []);

  useEffect(() => {
    try {
      window.localStorage.setItem(SCALE_KEY, String(scale));
    } catch {
      // Хранилище недоступно — масштаб просто не запомнится.
    }
  }, [scale]);

  /** Ширина карточки при выбранном масштабе: 100 % — это CARD_BASE. */
  const cardWidth = useMemo(() => cardWidthFor(scale, CARD_BASE), [scale]);

  /**
   * Раскладка сетки: сколько колонок, какой ширины карточка и где стоит ряд.
   *
   * Чем крупнее масштаб, тем меньше колонок, а чем мельче — тем больше. Число
   * рядов считает виртуализатор по числу рядов из rows.count, поэтому с
   * масштабом меняются и строки, и столбцы.
   */
  const layout = useMemo(
    () =>
      stageWidth > 0
        ? gridLayout(stageWidth, cardWidth, GAP)
        : {
            columns: COLUMNS_FALLBACK,
            cardWidth,
            width: COLUMNS_FALLBACK * cardWidth + (COLUMNS_FALLBACK - 1) * GAP,
            offset: 0,
          },
    [stageWidth, cardWidth],
  );
  const columns = layout.columns;
  /** Ширина карточки на самом деле: в узком окне она ужимается, а не вылезает. */
  const actualWidth = layout.cardWidth;

  /** Высоты и начала рядов: считаются из геометрии страниц, без замеров в DOM. */
  const rows = useMemo(() => {
    const heights: number[] = [];
    const tops: number[] = [];
    let top = 0;
    for (let start = 0; start < total; start += columns) {
      const end = Math.min(total, start + columns);
      let height = 0;
      for (let page = start; page < end; page += 1) {
        height = Math.max(height, thumbHeight(geometry?.[page], actualWidth));
      }
      heights.push(height + LABEL_HEIGHT);
      tops.push(top);
      top += height + LABEL_HEIGHT + GAP;
    }
    return { heights, tops, count: heights.length, size: Math.max(0, top - GAP) };
  }, [total, columns, actualWidth, geometry]);

  // Правило React Compiler про «несовместимую библиотеку» срабатывает на
  // любом виртуализаторе: он отдаёт функции, которые нельзя мемоизировать.
  // Здесь это безопасно — размеры рядов считаются заранее, без замеров узлов.
  // eslint-disable-next-line react-hooks/incompatible-library
  const virtualizer = useVirtualizer({
    count: rows.count,
    getScrollElement: () => scrollRef.current,
    estimateSize: (index) => (rows.heights[index] ?? 200) + GAP,
    overscan: OVERSCAN,
  });

  // Размеры рядов изменились (масштаб, документ) — виртуализатору нужно
  // пересчитать раскладку, иначе он продолжит мерить по прежним оценкам.
  useEffect(() => {
    virtualizer.measure();
  }, [virtualizer, rows]);

  const virtualRows = virtualizer.getVirtualItems();
  const visibleFrom = virtualRows.length ? virtualRows[0].index * columns + 1 : 0;
  const visibleTo = virtualRows.length
    ? Math.min(total, (virtualRows[virtualRows.length - 1].index + 1) * columns)
    : 0;

  /** Масштаб и верхняя видимая страница — для жеста, который приходит событием. */
  const gesture = useRef({ scale: SCALE_DEFAULT, visibleFrom: 0 });
  gesture.current = { scale, visibleFrom };

  // Ядро рисует страницы по очереди; видимые оно должно разбирать первыми.
  useEffect(() => {
    if (!token || visibleFrom === 0) return;
    api.setPageViewport(token, visibleFrom, visibleTo).catch(() => undefined);
  }, [token, visibleFrom, visibleTo]);

  // Окно закрылось — ядру больше не известен «видимый» диапазон органайзера.
  // Нулевой диапазон его забывает, и очередь снова идёт по порядку запросов
  // просмотрщика, пока тот не назовёт свой.
  useEffect(() => {
    if (!open) return;
    return () => {
      const current = docRef.current;
      if (current?.pageToken) {
        api.setPageViewport(current.pageToken, 0, 0).catch(() => undefined);
      }
    };
  }, [open]);

  // Окно открывается на той странице, которую человек читал: искать её глазами
  // в сетке из сотен карточек не приходится.
  const openedAt = useRef(false);
  useEffect(() => {
    if (!open) {
      openedAt.current = false;
      return;
    }
    if (openedAt.current || rows.count === 0) return;
    openedAt.current = true;
    const index = Math.floor((Math.max(1, view.page) - 1) / columns);
    virtualizer.scrollToIndex(Math.min(rows.count - 1, index), { align: 'center' });
  }, [open, rows.count, columns, view.page, virtualizer]);

  // Масштаб сменился — сетка переложилась. Держим на экране ту страницу, с
  // которой человек смотрел, иначе он потеряет место в документе.
  useEffect(() => {
    const page = zoomAnchor.current;
    if (page === null || rows.count === 0) return;
    zoomAnchor.current = null;
    const index = Math.floor((Math.max(1, page) - 1) / columns);
    virtualizer.scrollToIndex(Math.min(rows.count - 1, index), { align: 'start' });
  }, [scale, columns, rows.count, virtualizer]);

  // Пока окно открыто, щипок и Ctrl+колесо меняют масштаб **этого** окна, а не
  // документа за ним: окно встаёт на вершину стека окон и забирает жест себе.
  // У поддиалогов своего масштаба нет — на них жест гасится.
  useEffect(() => {
    if (!open) return;
    return pushModal('page-organizer', (event) => {
      const frame = dialogRef.current;
      if (!frame || !(event.target instanceof Node) || !frame.contains(event.target)) return;
      // `deltaMode: 1` — это строки, а не пиксели (так шлёт Firefox).
      const delta = event.deltaMode === 1 ? event.deltaY * 16 : event.deltaY;
      if (delta === 0) return;
      const current = gesture.current;
      // Экспонента: шаг ощущается одинаково и на мелком, и на крупном масштабе.
      const next = Math.round(current.scale * Math.exp(-delta * 0.0015));
      const clamped = Math.min(SCALE_MAX, Math.max(SCALE_MIN, next));
      if (clamped === current.scale) return;
      if (current.visibleFrom > 0) zoomAnchor.current = current.visibleFrom;
      setScale(clamped);
    });
  }, [open]);

  const allIds = useMemo(() => Array.from({ length: total }, (_, index) => index + 1), [total]);
  const selectedSet = useMemo(() => new Set(selection), [selection]);

  // ---------------------------------------------------------------------
  // Правки документа
  // ---------------------------------------------------------------------

  /**
   * Записать правку «на месте» и перевести окно в новое состояние.
   *
   * `next` получает ответ ядра и возвращает, какими страницы стали: окно
   * считает это само, потому что план правки известен ему целиком.
   */
  const commit = useCallback(
    async (
      title: string,
      message: string,
      run: (source: SourceRef, output: string) => Promise<unknown>,
      next: (result: unknown) => { pages: PageMeta[]; selection: number[] } | null,
    ): Promise<boolean> => {
      const current = docRef.current;
      if (!current || opInFlight.current > 0) return false;
      const before = pagesRef.current;
      let result: unknown = null;
      opInFlight.current += 1;
      const done = await editInPlace(current, title, async (source, output) => {
        result = await run(source, output);
        return result;
      }).finally(() => {
        opInFlight.current -= 1;
      });
      if (!done) return false;
      const after = next(result);
      if (after) {
        undoStack.current.push(before);
        redoStack.current = [];
        setPages(after.pages);
        setSelection(after.selection);
        setAnchor(after.selection[after.selection.length - 1] ?? null);
      }
      notify({
        kind: 'success',
        title: message,
        detail: t('tools.common.saveToApply'),
      });
      return true;
    },
    [editInPlace, notify, t],
  );

  /** Перенести блок страниц на место `index` среди оставшихся. */
  const reorder = useCallback(
    (moving: number[], index: number) => {
      const order = movedOrder(total, moving, index);
      if (isIdentity(order)) return;
      const after = positionsOf(order, moving);
      const plan: PagePlacement[] = order.map((source) => ({ source, rotate: 0 }));
      void commit(
        t('viewer.sidebar.reorderOp'),
        moving.length === 1
          ? t('viewer.sidebar.pageMovedTo', { from: moving[0], to: after[0] })
          : t('viewer.sidebar.pagesMoved', { count: moving.length, from: after[0] }),
        (source, output) => api.organizePages(source, plan, output),
        () => ({
          pages: order.map((source) => pagesRef.current[source - 1]),
          selection: after,
        }),
      );
    },
    [commit, total, t],
  );

  const rotate = useCallback(
    (targets: number[], angle: number) => {
      if (targets.length === 0) return;
      const spec = pagesSpec(targets);
      const set = new Set(targets);
      void commit(
        t('tools.organize.rotateOp'),
        t('viewer.sidebar.rotated', { spec: spec }),
        (source, output) => api.rotatePages(source, angle, spec, 'relative', output),
        () => ({
          pages: pagesRef.current.map((meta, index) =>
            set.has(index + 1)
              ? { ...meta, rotation: normalizeRotation(meta.rotation + angle) }
              : meta,
          ),
          selection: sortedUnique(targets),
        }),
      );
    },
    [commit, t],
  );

  const remove = useCallback(
    (targets: number[]) => {
      if (targets.length === 0) return;
      if (targets.length >= total) {
        notify({
          kind: 'error',
          title: t('viewer.sidebar.cannotDeleteAll'),
          detail: t('viewer.sidebar.needOnePage'),
        });
        return;
      }
      const spec = pagesSpec(targets);
      const set = new Set(targets);
      void commit(
        t('tools.organize.deleteOp'),
        t('viewer.sidebar.deleted', { spec: spec }),
        (source, output) => api.deletePages(source, spec, output),
        () => ({
          pages: pagesRef.current.filter((_, index) => !set.has(index + 1)),
          selection: [],
        }),
      );
    },
    [commit, notify, total, t],
  );

  /** Копии выделенных страниц — одним блоком сразу за последней выделенной. */
  const duplicate = useCallback(
    (targets: number[]) => {
      if (targets.length === 0) return;
      const sorted = sortedUnique(targets);
      const last = sorted[sorted.length - 1];
      const order: number[] = [];
      const copies: number[] = [];
      for (let page = 1; page <= total; page += 1) {
        order.push(page);
        if (page === last) {
          for (const source of sorted) {
            order.push(source);
            copies.push(order.length);
          }
        }
      }
      const plan: PagePlacement[] = order.map((source) => ({ source, rotate: 0 }));
      void commit(
        t('viewer.sidebar.duplicateOp'),
        sorted.length === 1
          ? t('viewer.sidebar.pageDuplicated', { page: sorted[0] })
          : t('viewer.sidebar.pagesDuplicated', { count: sorted.length }),
        (source, output) => api.organizePages(source, plan, output),
        () => ({
          pages: order.map((source) => ({ ...pagesRef.current[source - 1] })),
          selection: copies,
        }),
      );
    },
    [commit, total, t],
  );

  /** Пустой лист в позицию `after` (ноль — в самое начало). */
  const insertBlank = useCallback(
    (after: number) => {
      const plan: PagePlacement[] = [];
      for (let page = 1; page <= total; page += 1) {
        plan.push({ source: page, rotate: 0 });
        if (page === after) plan.push({ source: 0, rotate: 0 });
      }
      if (after === 0) plan.unshift({ source: 0, rotate: 0 });
      void commit(
        t('viewer.sidebar.insertBlankOp'),
        after === 0
          ? t('viewer.organizer.blankAtStart')
          : t('viewer.sidebar.blankInsertedAfter', { page: after }),
        (source, output) => api.organizePages(source, plan, output),
        () => ({
          pages: [
            ...pagesRef.current.slice(0, after),
            { origin: null, rotation: 0, inserted: 'blank' },
            ...pagesRef.current.slice(after),
          ],
          selection: [after + 1],
        }),
      );
    },
    [commit, total, t],
  );

  /** Страницы другого PDF в позицию `after`. */
  const insertFromFile = useCallback(
    async (after: number) => {
      const [path] = await api.pickFiles([api.PDF_FILTER], false);
      if (!path) return;
      const other: SourceRef = { path, pages: null, password: null };
      let outcome: OpOutcome | null = null;
      await commit(
        t('viewer.organizer.insertFromFileOp'),
        t('viewer.organizer.pagesFromFileInserted'),
        async (source, output) => {
          outcome = await api.insertPages(source, other, after, output);
          return outcome;
        },
        () => {
          const result = outcome as OpOutcome | null;
          const added = result ? Math.max(0, result.pageCount - total) : 0;
          const inserted: PageMeta[] = Array.from({ length: added }, () => ({
            origin: null,
            rotation: 0,
            inserted: 'file',
          }));
          return {
            pages: [
              ...pagesRef.current.slice(0, after),
              ...inserted,
              ...pagesRef.current.slice(after),
            ],
            selection: inserted.map((_, index) => after + 1 + index),
          };
        },
      );
    },
    [commit, total, t],
  );

  /** Шаг назад по истории документа. */
  const undo = useCallback(async () => {
    const current = docRef.current;
    if (!current || opInFlight.current > 0) return;
    const before = pagesRef.current;
    opInFlight.current += 1;
    const done = await undoEdit(current).finally(() => {
      opInFlight.current -= 1;
    });
    if (!done) {
      notify({ kind: 'error', title: t('viewer.organizer.nothingToUndo') });
      return;
    }
    const previous = undoStack.current.pop();
    if (previous) {
      redoStack.current.push(before);
      setPages(previous);
    } else {
      // Отменили правку, сделанную ещё до открытия окна: что именно вернулось,
      // окно не знает, поэтому страницы считаются исходными.
      setPages(identityPages(docRef.current?.info?.pageCount ?? 0));
    }
    setSelection([]);
    setAnchor(null);
  }, [notify, undoEdit, t]);

  /** Шаг вперёд по истории документа. */
  const redo = useCallback(async () => {
    const current = docRef.current;
    if (!current || opInFlight.current > 0) return;
    const before = pagesRef.current;
    opInFlight.current += 1;
    const done = await redoEdit(current).finally(() => {
      opInFlight.current -= 1;
    });
    if (!done) {
      notify({ kind: 'error', title: t('viewer.organizer.nothingToRedo') });
      return;
    }
    const next = redoStack.current.pop();
    if (next) {
      undoStack.current.push(before);
      setPages(next);
    } else {
      setPages(identityPages(docRef.current?.info?.pageCount ?? 0));
    }
    setSelection([]);
    setAnchor(null);
  }, [notify, redoEdit, t]);

  /** Извлечь выделенные страницы в отдельный файл. */
  const extract = useCallback(
    async (options: ExtractOptions) => {
      const current = docRef.current;
      if (!current) return;
      const targets = sortedUnique(selectionRef.current);
      if (targets.length === 0) return;
      const spec = pagesSpec(targets);
      const suggested = await api.suggestOutput(current.path, `страницы-${spec}`, 'pdf'); // lang-allow: суффикс имени выходного файла
      const output = await api.pickSavePath(suggested);
      if (!output) return;
      const result = await runTask(t('viewer.organizer.extractOp'), () =>
        api.extractPages(sourceOf(current), spec, output),
      );
      if (!result) return;
      setExtractOpen(false);
      notify({ kind: 'success', title: t('viewer.organizer.extracted', { spec: spec }), detail: output });
      if (options.openInTab) await openFiles([output]);
      if (options.remove) remove(targets);
    },
    [notify, openFiles, remove, runTask, sourceOf, t],
  );

  // ---------------------------------------------------------------------
  // Выделение
  // ---------------------------------------------------------------------

  const selectAll = useCallback(() => {
    setSelection(Array.from({ length: total }, (_, index) => index + 1));
    setAnchor(total || null);
  }, [total]);

  const clearSelection = useCallback(() => {
    setSelection([]);
    setAnchor(null);
  }, []);

  const selectEven = useCallback(() => setSelection(evenPages(total)), [total]);
  const selectOdd = useCallback(() => setSelection(oddPages(total)), [total]);

  const applyRange = useCallback(() => {
    const { pages: picked, error } = parsePageSpec(rangeText, total);
    if (error) {
      setRangeError(error);
      return;
    }
    setRangeError(null);
    setSelection(picked);
    setAnchor(picked[picked.length - 1] ?? null);
  }, [rangeText, total]);

  const onCardClick = useCallback(
    (page: number, event: PagePick) => {
      // Отпустили кнопку после переноса — это не щелчок по странице.
      if (justDragged.current) {
        justDragged.current = false;
        return;
      }
      const additive = event.ctrlKey || event.metaKey;
      if (event.shiftKey && anchor !== null) {
        const [from, to] = anchor <= page ? [anchor, page] : [page, anchor];
        const range = Array.from({ length: to - from + 1 }, (_, index) => from + index);
        setSelection(additive ? sortedUnique([...selection, ...range]) : range);
        return;
      }
      if (additive) {
        setSelection(
          selection.includes(page)
            ? selection.filter((number) => number !== page)
            : sortedUnique([...selection, page]),
        );
        setAnchor(page);
        return;
      }
      setSelection([page]);
      setAnchor(page);
    },
    [anchor, selection],
  );

  const togglePage = useCallback((page: number) => {
    setSelection((prev) =>
      prev.includes(page) ? prev.filter((number) => number !== page) : sortedUnique([...prev, page]),
    );
    setAnchor(page);
  }, []);

  const rotateOne = useCallback((page: number, angle: number) => rotate([page], angle), [rotate]);
  const removeOne = useCallback((page: number) => remove([page]), [remove]);

  /** Двойной щелчок: показать страницу в просмотрщике и закрыть окно. */
  const openInViewer = useCallback(
    (page: number) => {
      view.requestScroll(page);
      onClose();
    },
    [onClose, view],
  );

  const openInsertAt = useCallback(
    (after: number, event: React.MouseEvent<HTMLButtonElement>) => {
      const rect = event.currentTarget.getBoundingClientRect();
      setInsertMenu({ x: rect.left, y: rect.bottom + 4, after });
    },
    [],
  );

  /** Кнопка «Вставить» в панели: после последней выделенной или в конец. */
  const openInsertMenu = useCallback(() => {
    const rect = insertRef.current?.getBoundingClientRect();
    const current = selectionRef.current;
    setInsertMenu({
      x: rect?.left ?? 0,
      y: (rect?.bottom ?? 0) + 4,
      after: current.length > 0 ? current[current.length - 1] : total,
    });
  }, [total]);

  const insertActions = useCallback(
    (after: number): (MenuAction | 'separator')[] => [
      {
        id: 'blank',
        label: t('viewer.organizer.insertBlank'),
        icon: FilePlus2,
        hint: after === 0 ? t('viewer.organizer.atStart') : t('viewer.organizer.afterPage', { page: after }),
        onSelect: () => void insertBlank(after),
      },
      {
        id: 'file',
        label: t('viewer.organizer.insertFromPdf'),
        icon: FileUp,
        onSelect: () => void insertFromFile(after),
      },
    ],
    [insertBlank, insertFromFile, t],
  );

  // Рамка выделения: тянут по пустому месту сетки, карточки под ней
  // выделяются на лету. С Ctrl рамка добавляет к текущему выделению.
  const onGridPointerDown = useCallback((event: React.PointerEvent<HTMLDivElement>) => {
    if (event.button !== 0) return;
    const target = event.target as HTMLElement;
    if (target.closest('[data-page]') || target.closest('button')) return;
    event.preventDefault();

    const pointerId = event.pointerId;
    const start = { x: event.clientX, y: event.clientY };
    const additive = event.ctrlKey || event.metaKey;
    const base = additive ? selectionRef.current : [];
    let active = false;

    const onMove = (move: PointerEvent) => {
      if (move.pointerId !== pointerId) return;
      if (!active && Math.hypot(move.clientX - start.x, move.clientY - start.y) < MARQUEE_THRESHOLD) {
        return;
      }
      active = true;
      const box: Box = {
        x0: Math.min(start.x, move.clientX),
        y0: Math.min(start.y, move.clientY),
        x1: Math.max(start.x, move.clientX),
        y1: Math.max(start.y, move.clientY),
      };
      setMarquee(box);
      const hits: number[] = [];
      gridRef.current?.querySelectorAll<HTMLElement>('[data-page]').forEach((node) => {
        const rect = node.getBoundingClientRect();
        if (
          rect.left < box.x1 &&
          rect.right > box.x0 &&
          rect.top < box.y1 &&
          rect.bottom > box.y0
        ) {
          hits.push(Number(node.dataset.page));
        }
      });
      setSelection(sortedUnique([...base, ...hits]));
    };

    const onUp = (up: PointerEvent) => {
      if (up.pointerId !== pointerId) return;
      window.removeEventListener('pointermove', onMove);
      window.removeEventListener('pointerup', onUp);
      window.removeEventListener('pointercancel', onUp);
      setMarquee(null);
      // Щелчок по пустому месту без перетаскивания снимает выделение.
      if (!active && !additive) {
        setSelection([]);
        setAnchor(null);
      }
    };

    window.addEventListener('pointermove', onMove);
    window.addEventListener('pointerup', onUp);
    window.addEventListener('pointercancel', onUp);
  }, []);

  // ---------------------------------------------------------------------
  // Перенос
  // ---------------------------------------------------------------------

  const sensors = useSensors(useSensor(PointerSensor, { activationConstraint: { distance: 6 } }));

  const onDragStart = useCallback((event: DragStartEvent) => {
    const page = Number(event.active.id);
    const current = selectionRef.current;
    // За выделенную страницу тянут всё выделение, за прочую — её одну.
    const moving = current.includes(page) ? sortedUnique(current) : [page];
    if (!current.includes(page)) {
      setSelection([page]);
      setAnchor(page);
    }
    const state: DragState = { pages: moving, lead: page, slot: null };
    dragRef.current = state;
    setDrag(state);
  }, []);

  /**
   * Щель вставки по тому, что под перетаскиваемой карточкой.
   *
   * Карточка под курсором задаёт пару соседей, а с какой стороны от неё
   * встанет блок, решает середина перетаскиваемой карточки: левее середины —
   * перед ней, правее — после.
   */
  const slotOf = useCallback(
    (event: DragMoveEvent | DragEndEvent): number | null => {
      const state = dragRef.current;
      if (!state || !event.over) return null;
      const overPage = Number(event.over.id);
      // Над своей же карточкой щель не меняется.
      if (state.pages.includes(overPage)) return state.slot;
      const translated = event.active.rect.current.translated;
      const overRect = event.over.rect;
      const after = translated
        ? translated.left + translated.width / 2 > overRect.left + overRect.width / 2
        : false;
      return Math.max(0, Math.min(total, overPage - 1 + (after ? 1 : 0)));
    },
    [total],
  );

  const onDragMove = useCallback(
    (event: DragMoveEvent) => {
      const state = dragRef.current;
      if (!state) return;
      const slot = slotOf(event);
      if (slot !== state.slot) {
        const next: DragState = { ...state, slot };
        dragRef.current = next;
        setDrag(next);
      }
    },
    [slotOf],
  );

  const finishDrag = useCallback(
    (event: DragEndEvent | null) => {
      const state = dragRef.current;
      dragRef.current = null;
      setDrag(null);
      justDragged.current = true;
      window.setTimeout(() => {
        justDragged.current = false;
      }, 0);
      if (!state || !event) return;
      const slot = slotOf(event) ?? state.slot;
      if (slot === null) return;
      reorder(state.pages, indexOfSlot(state.pages, slot));
    },
    [reorder, slotOf],
  );

  const onDragEnd = useCallback((event: DragEndEvent) => finishDrag(event), [finishDrag]);
  const onDragCancel = useCallback(() => finishDrag(null), [finishDrag]);

  /** Яркая вертикальная полоска на стыке, куда встанет блок. */
  const indicator = useMemo(() => {
    if (!drag || drag.slot === null || total === 0) return null;
    const boundary = Math.max(0, Math.min(total, drag.slot));
    let row = Math.floor(boundary / columns);
    let column = boundary % columns;
    // Конец документа, а последний ряд заполнен целиком: полоска встаёт за
    // последней карточкой, а не в начале несуществующего ряда.
    if (boundary === total && column === 0 && row > 0) {
      row -= 1;
      column = columns;
    }
    return {
      left: PAD + layout.offset + column * (actualWidth + GAP) - GAP / 2,
      top: PAD + (rows.tops[row] ?? 0) + 4,
      height: Math.max(0, (rows.heights[row] ?? 0) - 8),
    };
  }, [drag, total, columns, actualWidth, layout.offset, rows]);

  // ---------------------------------------------------------------------
  // Клавиши
  // ---------------------------------------------------------------------

  /** Страница, о которой думает человек: последняя выбранная или текущая в просмотрщике. */
  const focusPage = useCallback((): number | null => {
    const candidate = anchor ?? selection[selection.length - 1] ?? view.page;
    return candidate >= 1 && candidate <= total ? candidate : null;
  }, [anchor, selection, total, view.page]);

  const handleKey = useCallback(
    (event: KeyboardEvent) => {
      // Пока окно открыто, клавиши принадлежат ему: просмотрщик, редактор и
      // палитра за спиной срабатывать не должны.
      event.stopPropagation();

      if (event.key === 'Escape') {
        event.preventDefault();
        if (preview !== null) setPreview(null);
        else if (extractOpen) setExtractOpen(false);
        else if (insertMenu) setInsertMenu(null);
        else onClose();
        return;
      }

      // В поле ввода сочетания принадлежат полю: Ctrl+A выделяет набранное.
      if (isTypingTarget(event.target)) return;

      const ctrl = event.ctrlKey || event.metaKey;
      const letter = letterOf(event);

      if (ctrl && !event.altKey) {
        if (letter === 'o' && event.shiftKey) {
          event.preventDefault();
          onClose();
          return;
        }
        if (event.shiftKey) return;
        if (letter === 'a') {
          event.preventDefault();
          selectAll();
        } else if (letter === 'l') {
          event.preventDefault();
          rotate(selectionRef.current, -90);
        } else if (letter === 'r') {
          event.preventDefault();
          rotate(selectionRef.current, 90);
        } else if (letter === 'z') {
          event.preventDefault();
          void undo();
        } else if (letter === 'y') {
          event.preventDefault();
          void redo();
        }
        return;
      }

      if (event.key === 'Delete' || event.key === 'Backspace') {
        event.preventDefault();
        remove(selectionRef.current);
        return;
      }

      if (event.key === ' ' || event.code === 'Space') {
        event.preventDefault();
        if (preview === null) setPreview(focusPage());
        return;
      }

      if (preview !== null) {
        if (event.key === 'ArrowLeft') {
          event.preventDefault();
          setPreview((page) => (page !== null && page > 1 ? page - 1 : page));
        } else if (event.key === 'ArrowRight') {
          event.preventDefault();
          setPreview((page) => (page !== null && page < total ? page + 1 : page));
        }
      }
    },
    [extractOpen, focusPage, insertMenu, onClose, preview, redo, remove, rotate, selectAll, total, undo],
  );

  useEffect(() => {
    if (!open) return;
    window.addEventListener('keydown', handleKey, true);
    return () => window.removeEventListener('keydown', handleKey, true);
  }, [open, handleKey]);

  if (!open || !doc) return null;

  const ready = Boolean(doc.info && token && total > 0);
  const hasSelection = selection.length > 0;
  const allSelected = hasSelection && selection.length >= total;
  const canUndo = (doc.history?.length ?? 0) > 0;
  const canRedo = (doc.future?.length ?? 0) > 0;
  /** Сменить масштаб, запомнив верхнюю видимую страницу: сетка переложится. */
  const applyScale = (next: number) => {
    const clamped = Math.min(SCALE_MAX, Math.max(SCALE_MIN, Math.round(next)));
    if (clamped === scale) return;
    if (visibleFrom > 0) zoomAnchor.current = visibleFrom;
    setScale(clamped);
  };
  const zoomBy = (step: number) => applyScale(scale + step);

  return createPortal(
    <div className="fixed inset-0 z-40 flex items-center justify-center bg-black/55 backdrop-blur-sm">
      <div
        ref={dialogRef}
        role="dialog"
        aria-modal="true"
        // Окно принимает фокус и само: иначе внутри, когда полей нет, фокус
        // некуда поставить.
        tabIndex={-1}
        aria-label={t('viewer.organizer.title', { name: doc.name })}
        style={{ width: '94vw', height: '92vh' }}
        // Без `overflow-hidden`: подсказки кнопок шапки показываются над окном.
        className="mp-anim-dialog flex flex-col rounded-2xl border border-line-mid bg-panel shadow-2xl"
      >
        {/* Шапка: название, живой счётчик, быстрый выбор и масштаб миниатюр. */}
        <header className="flex shrink-0 flex-wrap items-center gap-x-3 gap-y-1.5 border-b border-line px-4 py-2.5">
          <LayoutGrid className="h-4 w-4 shrink-0 text-accent-soft-fg" />
          <h2 className="min-w-0 truncate text-sm font-semibold text-primary">
            {t('viewer.organizer.title', { name: doc.name })}
          </h2>
          <span className="shrink-0 text-xs tabular-nums text-muted">
            {t('viewer.organizer.counts', { total: total, selected: selection.length })}
          </span>
          <span className="flex-1" />

          <div className="flex items-center gap-1" role="group" aria-label={t('viewer.organizer.quickSelect')}>
            <Chip onClick={selectAll} disabled={!ready}>
              {t('common.all')}</Chip>
            <Chip onClick={clearSelection} disabled={!hasSelection}>
              {t('viewer.organizer.clearSelection')}</Chip>
            <Chip onClick={selectEven} disabled={!ready}>
              {t('viewer.organizer.even')}</Chip>
            <Chip onClick={selectOdd} disabled={!ready}>
              {t('viewer.organizer.odd')}</Chip>
          </div>

          <form
            className="flex items-center gap-1"
            onSubmit={(event) => {
              event.preventDefault();
              applyRange();
            }}
          >
            <input
              value={rangeText}
              onChange={(event) => {
                setRangeText(event.target.value);
                setRangeError(null);
              }}
              placeholder="1-5, 8, 12-15"
              aria-label={t('viewer.organizer.pageRange')}
              aria-invalid={rangeError !== null}
              className={clsx(
                'w-36 rounded-md border bg-base px-2 py-1 text-xs text-primary outline-none transition-colors placeholder:text-faint',
                rangeError ? 'border-danger-line focus-visible:border-danger' : 'border-line-input focus-visible:border-accent',
              )}
            />
            <Chip type="submit" disabled={!ready}>
              {t('viewer.organizer.select')}</Chip>
          </form>

          <div className="flex items-center gap-1" role="group" aria-label={t('viewer.organizer.thumbScale')}>
            <IconButton
              size="sm"
              icon={<Minus className="h-3.5 w-3.5" />}
              label={t('viewer.organizer.smaller')}
              disabled={scale <= SCALE_MIN}
              onClick={() => zoomBy(-SCALE_STEP)}
            />
            <input
              type="range"
              min={SCALE_MIN}
              max={SCALE_MAX}
              step={SCALE_SLIDER_STEP}
              value={scale}
              onChange={(event) => applyScale(Number(event.target.value))}
              aria-label={t('viewer.organizer.thumbScalePercent')}
              className="h-1 w-24 cursor-pointer accent-accent-strong"
            />
            <IconButton
              size="sm"
              icon={<Plus className="h-3.5 w-3.5" />}
              label={t('viewer.organizer.larger')}
              disabled={scale >= SCALE_MAX}
              onClick={() => zoomBy(SCALE_STEP)}
            />
            <span className="w-11 text-[11px] tabular-nums text-faint">{scale} %</span>
            <span className="text-[11px] tabular-nums text-faint">{t('viewer.organizer.perRow', { count: columns })}</span>
          </div>

          {busy && <Spinner className="h-3.5 w-3.5" />}
          <IconButton
            icon={<X className="h-4 w-4" />}
            label={t('viewer.organizer.closeEsc')}
            onClick={onClose}
          />
        </header>

        {/* Панель групповых операций. */}
        <div className="flex shrink-0 flex-wrap items-center gap-1 border-b border-line bg-base/40 px-3 py-1.5">
          <ToolButton
            icon={RotateCcw}
            label={t('viewer.rotateLeft')}
            hint="Ctrl+L"
            disabled={!hasSelection || busy}
            onClick={() => rotate(selection, -90)}
          />
          <ToolButton
            icon={RotateCw}
            label={t('viewer.rotateRight')}
            hint="Ctrl+R"
            disabled={!hasSelection || busy}
            onClick={() => rotate(selection, 90)}
          />
          <ToolButton
            icon={Copy}
            label={t('viewer.duplicate')}
            hint={t('viewer.organizer.duplicateHint')}
            disabled={!hasSelection || busy}
            onClick={() => duplicate(selection)}
          />
          <ToolButton
            icon={FileDown}
            label={t('viewer.organizer.extractToPdf')}
            disabled={!hasSelection || busy}
            onClick={() => setExtractOpen(true)}
          />
          <ToolButton
            icon={Trash2}
            label={t('common.delete')}
            hint={allSelected ? t('viewer.sidebar.needOnePage') : undefined}
            danger
            disabled={!hasSelection || allSelected || busy}
            onClick={() => remove(selection)}
          />
          <span aria-hidden className="mx-1 h-4 w-px bg-line" />
          <div ref={insertRef}>
            <ToolButton
              icon={FilePlus2}
              label={t('common.paste')}
              hint={t('viewer.organizer.insertHint')}
              disabled={busy || !ready}
              onClick={openInsertMenu}
            />
          </div>
          <span className="flex-1" />
          <ToolButton
            icon={Undo2}
            label={t('common.undo')}
            hint="Ctrl+Z"
            disabled={!canUndo || busy}
            onClick={() => void undo()}
          />
          <ToolButton
            icon={Redo2}
            label={t('settings.environment.retry')}
            hint="Ctrl+Y"
            disabled={!canRedo || busy}
            onClick={() => void redo()}
          />
        </div>

        {/* Сетка страниц. */}
        <div
          ref={attachScroll}
          className="relative min-h-0 flex-1 overflow-y-auto"
          onPointerDown={onGridPointerDown}
        >
          {ready && token ? (
            <DndContext
              sensors={sensors}
              collisionDetection={closestCenter}
              // Карточки монтируются и снимаются на прокрутке, поэтому замеры
              // нужны постоянно, а не только в момент начала переноса.
              measuring={{ droppable: { strategy: MeasuringStrategy.Always } }}
              accessibility={{
                announcements: ANNOUNCEMENTS,
                screenReaderInstructions: SCREEN_READER,
              }}
              onDragStart={onDragStart}
              onDragMove={onDragMove}
              onDragEnd={onDragEnd}
              onDragCancel={onDragCancel}
            >
              <SortableContext items={allIds} strategy={rectSortingStrategy}>
                <div
                  ref={gridRef}
                  className="relative select-none"
                  style={{ height: rows.size + PAD * 2 }}
                >
                  {virtualRows.map((row) => {
                    const start = row.index * columns;
                    const end = Math.min(total, start + columns);
                    const cards: ReactNode[] = [];
                    for (let page = start + 1; page <= end; page += 1) {
                      cards.push(
                        <PageCard
                          key={page}
                          page={page}
                          meta={pages[page - 1]}
                          geometry={geometry?.[page - 1]}
                          token={token}
                          documentKey={doc.id}
                          width={actualWidth}
                          pixelRatio={pixelRatio}
                          selected={selectedSet.has(page)}
                          dimmed={drag?.pages.includes(page) ?? false}
                          dragging={drag !== null}
                          isLast={page === total}
                          onClick={onCardClick}
                          onDoubleClick={openInViewer}
                          onToggle={togglePage}
                          onRotate={rotateOne}
                          onPreview={setPreview}
                          onDelete={removeOne}
                          onInsert={openInsertAt}
                        />,
                      );
                    }
                    return (
                      <div
                        key={row.key}
                        className="absolute flex"
                        style={{
                          gap: GAP,
                          left: PAD + layout.offset,
                          width: layout.width,
                          transform: `translateY(${row.start + PAD}px)`,
                        }}
                      >
                        {cards}
                      </div>
                    );
                  })}

                  {indicator && (
                    <div
                      aria-hidden
                      className="pointer-events-none absolute z-30 w-1 -translate-x-1/2 rounded-full bg-accent shadow-[0_0_0_1px_rgba(96,165,250,0.4),0_0_12px_rgba(96,165,250,0.7)]"
                      style={{
                        left: indicator.left,
                        top: indicator.top,
                        height: indicator.height,
                      }}
                    />
                  )}
                </div>
              </SortableContext>

              <DragOverlay>
                {drag ? (
                  <div className="relative" style={{ width: actualWidth }}>
                    <div className="overflow-hidden rounded-lg border-2 border-accent-strong bg-white shadow-2xl">
                      <div
                        className="relative bg-white"
                        style={{
                          height: thumbHeight(geometry?.[drag.lead - 1], actualWidth),
                        }}
                      >
                        <SwapImage
                          src={thumbnailUrl(
                            token,
                            drag.lead,
                            thumbSide(geometry?.[drag.lead - 1], actualWidth, pixelRatio),
                          )}
                          alt=""
                          documentKey={doc.id}
                        />
                      </div>
                    </div>
                    {/* Стопка: за ведущей карточкой видны остальные листы блока. */}
                    {drag.pages.length > 1 && (
                      <>
                        <div
                          aria-hidden
                          className="pointer-events-none absolute inset-0 translate-x-1.5 translate-y-1.5 rounded-lg border-2 border-accent-strong bg-white/85"
                        />
                        <div
                          aria-hidden
                          className="pointer-events-none absolute inset-0 translate-x-3 translate-y-3 rounded-lg border-2 border-accent-strong bg-white/65"
                        />
                        <span className="absolute -right-2 -top-2 rounded-full bg-accent-fill px-2 py-0.5 text-[11px] font-semibold text-accent-fg shadow">
                          {t('viewer.pageCountShort', { n: drag.pages.length })}</span>
                      </>
                    )}
                  </div>
                ) : null}
              </DragOverlay>
            </DndContext>
          ) : (
            <div className="flex h-full items-center justify-center gap-2 text-xs text-faint">
              <Spinner className="h-3.5 w-3.5" />
              {t('viewer.organizer.preparingPages')}</div>
          )}
        </div>

        <footer className="flex shrink-0 items-center gap-3 border-t border-line px-4 py-1.5 text-[11px] text-faint">
          {rangeError ? (
            <span className="text-danger-fg">{rangeError}</span>
          ) : (
            <span>{t('viewer.organizer.dragTip')}</span>
          )}
          <span className="flex-1" />
          <span>
            {t('viewer.organizer.shortcutsHint')}</span>
        </footer>
      </div>

      {preview !== null && token && (
        <PagePreview
          token={token}
          documentKey={doc.id}
          page={preview}
          total={total}
          geometry={geometry?.[preview - 1]}
          onClose={() => setPreview(null)}
          onNavigate={(page) => setPreview(Math.min(total, Math.max(1, page)))}
          onRotate={(angle) => rotate([preview], angle)}
        />
      )}

      {extractOpen && (
        <ExtractDialog
          pages={sortedUnique(selection)}
          total={total}
          onClose={() => setExtractOpen(false)}
          onConfirm={(options) => void extract(options)}
        />
      )}

      {insertMenu && (
        <ContextMenu
          position={{ x: insertMenu.x, y: insertMenu.y }}
          actions={insertActions(insertMenu.after)}
          onClose={() => setInsertMenu(null)}
        />
      )}

      {marquee && (
        <div
          aria-hidden
          className="pointer-events-none fixed z-50 rounded-sm border border-accent bg-accent/15"
          style={{
            left: marquee.x0,
            top: marquee.y0,
            width: marquee.x1 - marquee.x0,
            height: marquee.y1 - marquee.y0,
          }}
        />
      )}
    </div>,
    document.body,
  );
}
