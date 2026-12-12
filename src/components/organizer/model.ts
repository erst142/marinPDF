/**
 * Чистая логика органайзера страниц: порядок, выделение, разбор диапазона.
 *
 * Здесь нет ни React, ни вызовов ядра: всё, что окно считает, считается этими
 * функциями. Перестановка выражена так же, как её понимает ядро, — списком
 * исходных номеров страниц, — поэтому «куда встанет блок» и «что уйдёт в
 * `organize_pages`» считаются одним и тем же местом.
 */

import type { PageGeometry } from '../../api/types';
import { t as translate } from '../../lang/core';

/** Что органайзер помнит о странице за время сессии. */
export interface PageMeta {
  /**
   * Номер, под которым страница стояла, когда окно открыли.
   *
   * `null` — страницы в документе не было: её вставили здесь.
   */
  origin: number | null;
  /** Накопленный поворот в градусах: 0, 90, 180 или 270. */
  rotation: number;
  /** Страница вставлена в этой сессии: пустой лист или страницы из файла. */
  inserted: 'blank' | 'file' | null;
}

/** Страницы, какими они были до правок: каждая на своём месте. */
export function identityPages(total: number): PageMeta[] {
  return Array.from({ length: total }, (_, index) => ({
    origin: index + 1,
    rotation: 0,
    inserted: null,
  }));
}

/** Поворот к четверти круга: 450 → 90, −90 → 270. */
export function normalizeRotation(degrees: number): number {
  return ((degrees % 360) + 360) % 360;
}

/** Номера по возрастанию, без повторов. */
export function sortedUnique(pages: number[]): number[] {
  return [...new Set(pages)].sort((a, b) => a - b);
}

/**
 * Порядок, в котором страницы `moving` стоят подряд, а прочие — как стояли.
 *
 * `index` — место блока среди **оставшихся** страниц, с нуля. Так перенос
 * мышью и «Переместить…» сводятся к одному: мышь даёт щель между исходными
 * страницами (см. `indexOfSlot`), человек — номер, на котором блок окажется.
 */
export function movedOrder(total: number, moving: number[], index: number): number[] {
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
export function indexOfSlot(moving: number[], slot: number): number {
  const set = new Set(moving);
  let index = 0;
  for (let page = 1; page <= slot; page += 1) if (!set.has(page)) index += 1;
  return index;
}

/** Номера, на которых после перестановки оказались страницы блока. */
export function positionsOf(order: number[], moving: number[]): number[] {
  const set = new Set(moving);
  return order.flatMap((page, index) => (set.has(page) ? [index + 1] : []));
}

/** Порядок, при котором документ не изменится. */
export const isIdentity = (order: number[]): boolean =>
  order.every((page, index) => page === index + 1);

/** Чётные страницы документа. */
export const evenPages = (total: number): number[] =>
  Array.from({ length: total }, (_, index) => index + 1).filter((page) => page % 2 === 0);

/** Нечётные страницы документа. */
export const oddPages = (total: number): number[] =>
  Array.from({ length: total }, (_, index) => index + 1).filter((page) => page % 2 === 1);

export interface RangeResult {
  pages: number[];
  /** Почему разобрать не вышло. `null` — всё в порядке. */
  error: string | null;
}

/**
 * Разбор строки вида `1-5, 8, 12-15`.
 *
 * Запятая, точка с запятой и пробел разделяют номера; тире бывает и коротким,
 * и длинным. Номера проверяются по границам документа: страница за его
 * пределами — ошибка, а не молчаливое усечение.
 */
export function parsePageSpec(text: string, total: number): RangeResult {
  const cleaned = text.trim().replace(/\s*([-–—])\s*/g, '$1');
  if (!cleaned) {
    return { pages: [], error: translate('viewer.organizer.enterPages') };
  }
  const pages = new Set<number>();
  for (const token of cleaned.split(/[\s,;]+/).filter(Boolean)) {
    const range = /^(\d+)-(\d+)$/.exec(token);
    const single = range ? null : /^(\d+)$/.exec(token);
    const match = range ?? single;
    if (!match) {
      return {
        pages: [],
        error: translate('viewer.organizer.unknownToken', { token: token }),
      };
    }
    const from = Number(match[1]);
    const to = Number(range ? range[2] : match[1]);
    if (from < 1 || to > total) {
      return { pages: [], error: translate('viewer.organizer.noSuchPage', { token: token, total: total }) };
    }
    if (from > to) {
      return { pages: [], error: translate('viewer.organizer.rangeBackwards', { token: token }) };
    }
    for (let page = from; page <= to; page += 1) pages.add(page);
  }
  return { pages: sortedUnique([...pages]), error: null };
}

/**
 * Ширина карточки при масштабе в процентах.
 *
 * 100 % — это базовая ширина; всё, что крупнее или мельче, меняет и ширину
 * карточки, и число страниц в ряду.
 */
export function cardWidthFor(scale: number, base: number): number {
  return Math.round((base * scale) / 100);
}

/**
 * Раскладка сетки под ширину окна.
 *
 * Колонок столько, сколько влезет при выбранном масштабе, а место, что
 * осталось, делится поровну между краями окна: ряд встаёт по центру, и
 * отступы слева и справа выходят одинаковыми.
 */
export interface GridLayout {
  /** Сколько карточек в ряду. */
  columns: number;
  /** Ширина карточки на экране. */
  cardWidth: number;
  /** Ширина ряда: карточки и промежутки между ними. */
  width: number;
  /** Сдвиг ряда от левого края окна: половина свободного места. */
  offset: number;
}

export function gridLayout(stageWidth: number, cardWidth: number, gap: number): GridLayout {
  if (stageWidth <= 0) {
    return { columns: 1, cardWidth, width: cardWidth, offset: 0 };
  }
  // В узком окне карточка ужимается, а не вылезает за его край.
  const width = Math.max(60, Math.min(cardWidth, stageWidth));
  const columns = Math.max(1, Math.floor((stageWidth + gap) / (width + gap)));
  const rowWidth = columns * width + (columns - 1) * gap;
  // Свободное место делится пополам: поля слева и справа выходят одинаковыми.
  const offset = Math.max(0, Math.floor((stageWidth - rowWidth) / 2));
  return { columns, cardWidth: width, width: rowWidth, offset };
}

/**
 * Высота миниатюры при заданной ширине карточки.
 *
 * Пропорции берутся у геометрии страницы (это уже видимый размер, с учётом
 * поворота), а слишком длинный лист — рулон или панорама — не раздувает ряд:
 * такие страницы показываются вписанными в потолок по высоте.
 */
export function thumbHeight(geometry: PageGeometry | undefined, width: number): number {
  const ratio = geometry ? geometry.heightPt / geometry.widthPt : 842 / 595;
  return Math.round(width * Math.min(2.4, Math.max(0.5, ratio)));
}

/**
 * Длинная сторона эскиза в точках экрана.
 *
 * Ядро вписывает лист в квадрат `max × max`, поэтому у книжного листа ширина
 * выходит меньше `max` — длинная сторона пересчитывается через пропорции.
 */
export function thumbSide(
  geometry: PageGeometry | undefined,
  width: number,
  pixelRatio: number,
): number {
  const aspect = geometry ? Math.max(geometry.widthPt, geometry.heightPt) / geometry.widthPt : 1;
  return Math.round(width * pixelRatio * aspect);
}
