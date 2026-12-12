/**
 * Редактор абзацной рамки текста на листе.
 *
 * «Редактировать текст» и «Добавить текст» открывают один и тот же экземпляр:
 * у готового абзаца рамка ложится по его чернилам, у нового — по протянутой
 * области. Дальше с рамкой делают одно и то же:
 *
 * * **перетаскивание** — за внешний ободок шириной 5 px; стрелки двигают рамку
 *   на 1 pt, с Shift — на 10 pt;
 * * **восемь ручек** — боковые меняют ширину, и текст тут же переносится
 *   заново, а высота подстраивается под число строк; верхняя и нижняя задают
 *   высоту руками; угловая с Shift растит ширину и кегль разом;
 * * **магнитные направляющие** — край прилипает к границам колонки и к краям
 *   и центрам соседних абзацев, если до них не больше 4 px на экране;
 * * **два состояния** — выделен контейнер (сплошная рамка, ручки, стрелки,
 *   Delete) или идёт набор (каретка, выделение мышью, Shift+стрелки);
 * * **мультиклики** — 1× каретка, 2× слово, 3× строка после переноса, 4× и
 *   Ctrl+A — весь текст;
 * * **плавающая панель** — шрифт, кегль, B/I/U, цвет, четыре выравнивания,
 *   «Сдвигать блоки ниже», «Применить» и «Отмена».
 *
 * Текст лежит в скрытой `textarea`: набор, буфер обмена, отмена и даже
 * Shift+стрелки работают в ней сами, а здесь из её значения и выделения
 * рисуются строки, каретка и выделение. Оформление хранится прогонами
 * (`InlineSpan`) и правится по разнице текста: у набранного куска — текущий
 * стиль, у нетронутого — свой.
 *
 * Перенос строк повторяет ядро (`ops::typeset`): те же куски «слово и пробелы
 * за ним», тот же жадный набор, та же выключка по формату. Ширины меряются
 * холстом тем же шрифтом, каким текст нарисован, — поэтому предпросмотр
 * совпадает с тем, что ляжет в файл. Единственное отличие — перенос по
 * слогам: словарь переносов есть только у ядра, и здесь длинное слово
 * переносится по знакам.
 */

import clsx from 'clsx';
import { AlignCenter, AlignJustify, AlignLeft, AlignRight, ArrowDownUp, Check, Underline, X, type LucideIcon } from 'lucide-react';
import { useEffect, useMemo, useRef, useState, type CSSProperties, type ReactNode } from 'react';

import type { InlineSpan, TextAlign, TextFrameEdit, TextFrameInfo, ViewRect } from '../api/types';
import { familyOfFont, fontCss, fontName, useSystemFonts } from '../app/fonts';
import { formatCommand, nextSize, type FormatCommand } from '../app/hotkeys';
import { undoInField, useTextHistory } from '../app/textundo';
import type { MessageKey } from '../lang/areas';
import { useLang } from '../lang/react';
import type { SheetBox } from './NoteComposer';
import { hold, TextStyleBar, type TextStyle } from './NoteToolbar';
import { openDropdown, Tooltip } from './ui';

// ---------------------------------------------------------------------------
// Размеры
// ---------------------------------------------------------------------------

/** Сторона хитбокса ручки, экранные точки. */
const GRIP = 8;
/** Толщина внешнего ободка: за него рамку тянут целиком. */
const RING = 5;
/** На каком расстоянии край прилипает к направляющей, экранные точки. */
const SNAP = 4;
/** Меньше этого рамка не становится, пункты. */
const MIN_WIDTH = 24;
const MIN_HEIGHT = 6;
/** Допуск сравнения ширин, пункты. */
const EPS = 0.01;

/** Ручки: где на рамке, в долях полусторон, −1…1 по каждой оси. */
const GRIPS = [
  { hx: -1, hy: -1, cursor: 'nwse-resize' },
  { hx: 0, hy: -1, cursor: 'ns-resize' },
  { hx: 1, hy: -1, cursor: 'nesw-resize' },
  { hx: 1, hy: 0, cursor: 'ew-resize' },
  { hx: 1, hy: 1, cursor: 'nwse-resize' },
  { hx: 0, hy: 1, cursor: 'ns-resize' },
  { hx: -1, hy: 1, cursor: 'nesw-resize' },
  { hx: -1, hy: 0, cursor: 'ew-resize' },
] as const;

const ALIGNMENTS: { value: TextAlign; title: MessageKey; icon: LucideIcon }[] = [
  { value: 'left', title: 'editor.note.alignLeft', icon: AlignLeft },
  { value: 'center', title: 'editor.note.alignCenter', icon: AlignCenter },
  { value: 'right', title: 'editor.note.alignRight', icon: AlignRight },
  { value: 'justify', title: 'editor.note.alignJustify', icon: AlignJustify },
];

// ---------------------------------------------------------------------------
// Метрики шрифта
// ---------------------------------------------------------------------------

type Installed = { name: string }[];

const context = typeof document === 'undefined' ? null : document.createElement('canvas').getContext('2d');
const widths = new Map<string, number>();
const boxes = new Map<string, { ascent: number; descent: number }>();

/**
 * Ширина текста в пунктах.
 *
 * Кегль в пунктах равен кеглю в пикселях холста: рамка рисуется в пунктах
 * страницы, а масштаб применяется ко всему слою. Меряется тем же шрифтом,
 * каким текст нарисован, — иначе предпросмотр разошёлся бы с файлом.
 */
function measure(font: string, text: string): number {
  if (!context || !text) return 0;
  const key = `${font}\u0000${text}`;
  const known = widths.get(key);
  if (known !== undefined) return known;
  context.font = font;
  const width = context.measureText(text).width;
  // Кэш растёт от набора: длинный текст даёт тысячи ключей, а рамка одна.
  if (widths.size > 50_000) widths.clear();
  widths.set(key, width);
  return width;
}

/** Высота букв над базовой линией и под ней, пункты. */
function fontBox(font: string, size: number): { ascent: number; descent: number } {
  const known = boxes.get(font);
  if (known) return known;
  let box = { ascent: size * 0.8, descent: size * 0.2 };
  if (context) {
    context.font = font;
    const metrics = context.measureText('x');
    if (metrics.fontBoundingBoxAscent && metrics.fontBoundingBoxDescent) {
      box = { ascent: metrics.fontBoundingBoxAscent, descent: metrics.fontBoundingBoxDescent };
    }
  }
  boxes.set(font, box);
  return box;
}

/** Экранная гарнитура прогона. */
const cssOf = (span: InlineSpan, installed: Installed) => fontCss(familyOfFont(span.font, installed));

/** Шрифт прогона для холста и для строки. */
const fontOf = (span: InlineSpan, installed: Installed) =>
  `${span.italic ? 'italic ' : ''}${span.bold ? '700 ' : '400 '}${span.size > 0 ? span.size : 11}px ${cssOf(span, installed)}`;

// ---------------------------------------------------------------------------
// Прогоны текста
// ---------------------------------------------------------------------------

const styleKey = (span: InlineSpan) =>
  [
    span.font,
    span.size,
    span.bold,
    span.italic,
    span.superscript,
    span.subscript,
    span.color,
    span.rise,
    span.underline,
    // Исходный шрифт страницы — тоже часть оформления: два соседних прогона
    // одного вида, но набранные разными шрифтами документа, сливать нельзя,
    // иначе правка вернёт текст чужому шрифту.
    (span.fontResourceName ?? []).join(','),
    span.fontObjectId ? span.fontObjectId.join(',') : '',
  ].join('\u0001');

/** Склеивает соседние прогоны одного оформления и выбрасывает пустые. */
function mergeSpans(spans: InlineSpan[]): InlineSpan[] {
  const out: InlineSpan[] = [];
  for (const span of spans) {
    if (!span.text) continue;
    const last = out[out.length - 1];
    if (last && styleKey(last) === styleKey(span)) last.text += span.text;
    else out.push({ ...span });
  }
  return out;
}

/** Делит прогон по смещению `at` — в знаках JavaScript, как и выделение. */
function splitAt(spans: InlineSpan[], at: number): InlineSpan[] {
  const out: InlineSpan[] = [];
  let offset = 0;
  for (const span of spans) {
    const end = offset + span.text.length;
    if (at > offset && at < end) {
      out.push({ ...span, text: span.text.slice(0, at - offset) });
      out.push({ ...span, text: span.text.slice(at - offset) });
    } else out.push(span);
    offset = end;
  }
  return out;
}

/** Заменяет диапазон `[from, to)` текстом `text` с оформлением `style`. */
function replaceRange(spans: InlineSpan[], from: number, to: number, text: string, style: InlineSpan): InlineSpan[] {
  const cut = splitAt(splitAt(spans, from), to);
  const before: InlineSpan[] = [];
  const after: InlineSpan[] = [];
  let offset = 0;
  for (const span of cut) {
    const start = offset;
    offset += span.text.length;
    if (offset <= from) before.push(span);
    else if (start >= to) after.push(span);
    // Прогон целиком внутри диапазона — выбрасывается.
  }
  return mergeSpans([...before, ...(text ? [{ ...style, text }] : []), ...after]);
}

/** Прогон, которому принадлежит знак `index`. */
function spanAt(spans: InlineSpan[], index: number): InlineSpan | null {
  let at = 0;
  for (const span of spans) {
    if (index < at + span.text.length) return span;
    at += span.text.length;
  }
  return spans.length ? spans[spans.length - 1] : null;
}

/** Прогон, которого в тексте больше всех: его кегль и цвет — основные. */
function dominant(spans: InlineSpan[]): InlineSpan | null {
  let best: InlineSpan | null = null;
  for (const span of spans) if (!best || span.text.length > best.text.length) best = span;
  return best;
}

const isHigh = (code: number) => code >= 0xd800 && code <= 0xdbff;
const isLow = (code: number) => code >= 0xdc00 && code <= 0xdfff;

function initialSpans(frame: TextFrameInfo | null): InlineSpan[] {
  if (!frame) return [];
  // Шрифт блока не прочесть: в прогонах вместо букв стоит знак замены. Показывать
  // его нельзя — человек увидит мусор и примет за текст документа.
  if (!frame.editable) return [];
  return mergeSpans(
    frame.spans.map((span) => ({
      ...span,
      size: span.size > 0 ? span.size : frame.fontSize,
      color: span.color || frame.color,
    })),
  );
}

/**
 * Оформление рамки: первый её прогон.
 *
 * У блока с непрочитанным шрифтом прогонов с текстом нет, но ссылка на
 * исходный шрифт страницы в них осталась — по ней ядро подберёт похожий
 * системный шрифт и подгонит ширину набора.
 */
function frameStyle(frame: TextFrameInfo | null): InlineSpan | null {
  if (!frame) return null;
  const first = frame.spans[0];
  if (first) {
    return {
      ...first,
      text: '',
      size: first.size > 0 ? first.size : frame.fontSize,
      color: first.color || frame.color,
    };
  }
  return {
    text: '',
    font: frame.fontFamily,
    size: frame.fontSize,
    bold: /bold/i.test(frame.fontFamily),
    italic: /italic/i.test(frame.fontFamily),
    superscript: false,
    subscript: false,
    color: frame.color,
    rise: 0,
    underline: false,
  };
}

function initialTyping(frame: TextFrameInfo | null, style: TextStyle): InlineSpan {
  const first = frameStyle(frame);
  if (first) return first;
  return {
    text: '',
    font: fontName(style.font, style.bold, style.italic),
    size: style.size,
    bold: style.bold,
    italic: style.italic,
    superscript: false,
    subscript: false,
    color: style.color,
    rise: 0,
    underline: false,
  };
}

// ---------------------------------------------------------------------------
// Перенос строк — тот же алгоритм, что в ядре (`ops::typeset`)
// ---------------------------------------------------------------------------

interface Piece {
  span: number;
  /** Смещения внутри текста прогона. */
  start: number;
  end: number;
  /** Конец пробелов за словом. */
  gapEnd: number;
  width: number;
  gap: number;
  /** После куска — принудительный перевод строки. */
  brk: boolean;
}

interface LaidPiece {
  span: number;
  /** Смещения в общем тексте рамки. */
  from: number;
  to: number;
  text: string;
  x: number;
  width: number;
}

interface LaidLine {
  pieces: LaidPiece[];
  from: number;
  to: number;
}

type Measure = (span: number, text: string) => number;

const isSpace = (ch: string) => /\s/.test(ch);
/** Неразрывные пробелы переносом не считаются: ради этого их и ставят. */
const isBreakSpace = (ch: string) => isSpace(ch) && ch !== '\u00a0' && ch !== '\u2007' && ch !== '\u202f';

/** Иероглиф, кана, хангыль или знак препинания этих письменностей. */
function isCjk(ch: string): boolean {
  const code = ch.codePointAt(0) ?? 0;
  return (
    (code >= 0x1100 && code <= 0x11ff) ||
    (code >= 0x2e80 && code <= 0x2fdf) ||
    (code >= 0x3000 && code <= 0x303f) ||
    (code >= 0x3040 && code <= 0x30ff) ||
    (code >= 0x3100 && code <= 0x31ff) ||
    (code >= 0x3200 && code <= 0x33ff) ||
    (code >= 0x3400 && code <= 0x4dbf) ||
    (code >= 0x4e00 && code <= 0x9fff) ||
    (code >= 0xa000 && code <= 0xa4cf) ||
    (code >= 0xac00 && code <= 0xd7af) ||
    (code >= 0xf900 && code <= 0xfaff) ||
    (code >= 0xfe30 && code <= 0xfe4f) ||
    (code >= 0xff00 && code <= 0xffef) ||
    (code >= 0x20000 && code <= 0x3ffff)
  );
}

/** Знаки, которые строку не начинают. */
const CLOSING = '。，、；：？！）》」』】〉〕〗〙〛…‥·‧,.;:?!)]}»›”’';
/** Знаки, которыми строка не кончается. */
const OPENING = '（《「『【〈〔〖〘〚([{«‹“‘';

/** Знак, который продолжает предыдущий: диакритика, селектор варианта. */
function extendsPrevious(ch: string): boolean {
  const code = ch.codePointAt(0) ?? 0;
  return (
    (code >= 0x300 && code <= 0x36f) ||
    (code >= 0x1ab0 && code <= 0x1aff) ||
    (code >= 0x1dc0 && code <= 0x1dff) ||
    (code >= 0x20d0 && code <= 0x20ff) ||
    (code >= 0x3099 && code <= 0x309a) ||
    (code >= 0xfe00 && code <= 0xfe0f) ||
    (code >= 0xfe20 && code <= 0xfe2f) ||
    (code >= 0xe0100 && code <= 0xe01ef)
  );
}

/**
 * Где строку можно перенести: позиции, с которых может начаться следующая.
 *
 * Ядро берёт их из таблицы UAX #14 и оставляет только те, что стоят после
 * пробела или рядом с иероглифом. Здесь то же самое без таблицы: после
 * пробелов и между иероглифами, но не перед знаком, который строку не
 * начинает, и не после открывающей скобки.
 */
function breakPoints(text: string): number[] {
  const chars: { ch: string; at: number }[] = [];
  for (let i = 0; i < text.length; ) {
    const code = text.codePointAt(i) ?? 0;
    const size = code > 0xffff ? 2 : 1;
    chars.push({ ch: String.fromCodePoint(code), at: i + size });
    i += size;
  }
  const points: number[] = [];
  for (let k = 1; k < chars.length; k++) {
    const before = chars[k - 1].ch;
    const after = chars[k].ch;
    if (isSpace(before)) {
      // Между двумя пробелами переноса нет: кусок — слово и все пробелы за ним.
      if (k >= 2 && isSpace(chars[k - 2].ch)) continue;
      points.push(chars[k].at);
      continue;
    }
    if (!isCjk(before) && !isCjk(after)) continue;
    if (CLOSING.includes(after) || OPENING.includes(before) || extendsPrevious(after)) continue;
    points.push(chars[k].at);
  }
  if (text.length) points.push(text.length);
  return points;
}

/** Куски строки: слово и пробелы за ним; у иероглифов — один знак. */
function wrapPieces(text: string, width: (piece: string) => number): Omit<Piece, 'span' | 'brk'>[] {
  const space = width(' ');
  const out: Omit<Piece, 'span' | 'brk'>[] = [];
  let start = 0;
  for (const at of breakPoints(text)) {
    const slice = text.slice(start, at);
    let end = slice.length;
    while (end > 0 && isBreakSpace(slice[end - 1])) end--;
    const tail = slice.slice(end);
    out.push({
      start,
      end: start + end,
      gapEnd: at,
      width: width(slice.slice(0, end)),
      // Прочие пробелы за словом рисуются обычным пробелом по счёту.
      gap: space * [...tail].length,
    });
    start = at;
  }
  return out;
}

/** Строки текста по переводам `\n` (и `\r\n`): диапазоны без перевода строки. */
function hardLines(text: string): [number, number][] {
  const out: [number, number][] = [];
  let start = 0;
  for (let at = text.indexOf('\n'); at !== -1; at = text.indexOf('\n', start)) {
    const end = at > start && text[at - 1] === '\r' ? at - 1 : at;
    out.push([start, end]);
    start = at + 1;
  }
  const end = text.length > start && text[text.length - 1] === '\r' ? text.length - 1 : text.length;
  out.push([start, end]);
  return out;
}

/** Куски текста рамки: слова с пробелами за ними, у иероглифов — по знаку. */
function piecesOf(spans: InlineSpan[], measure: Measure): Piece[] {
  const out: Piece[] = [];
  spans.forEach((span, index) => {
    if (!span.text) return;
    const lines = hardLines(span.text);
    lines.forEach(([start, end], number) => {
      const wraps = wrapPieces(span.text.slice(start, end), (piece) => measure(index, piece));
      if (wraps.length === 0) {
        // Хвостовой перевод строки — не строка: за ним текста нет, и лишняя
        // пустая строка подняла бы рамку на целый интерлиньяж.
        if (number + 1 === lines.length && end === span.text.length) return;
        // Пустая строка — тоже строка: отступ между абзацами.
        out.push({ span: index, start, end, gapEnd: end, width: 0, gap: 0, brk: true });
        return;
      }
      const last = wraps.length - 1;
      wraps.forEach((piece, at) => {
        out.push({
          span: index,
          start: start + piece.start,
          end: start + piece.end,
          gapEnd: start + piece.gapEnd,
          width: piece.width,
          gap: piece.gap,
          // Перевод строки внутри прогона — граница абзаца; в конце последнего
          // прогона — тоже, чтобы строка закрылась.
          brk: at === last && (number + 1 < lines.length || index + 1 === spans.length),
        });
      });
    });
  });
  return out;
}

/** Слово шире строки: режется по знакам, в строке всегда остаётся хотя бы один. */
function splitOverlong(piece: Piece, text: string, width: number, measure: Measure): Piece[] {
  const out: Piece[] = [];
  let start = piece.start;
  while (measure(piece.span, text.slice(start, piece.end)) > width + EPS) {
    let at = start;
    for (let i = start; i < piece.end; ) {
      const code = text.codePointAt(i) ?? 0;
      const next = i + (code > 0xffff ? 2 : 1);
      if (i > start && measure(piece.span, text.slice(start, next)) > width + EPS) break;
      at = next;
      i = next;
    }
    out.push({
      span: piece.span,
      start,
      end: at,
      gapEnd: at,
      width: measure(piece.span, text.slice(start, at)),
      gap: 0,
      brk: false,
    });
    start = at;
  }
  out.push({
    span: piece.span,
    start,
    end: piece.end,
    gapEnd: piece.gapEnd,
    width: measure(piece.span, text.slice(start, piece.end)),
    gap: piece.gap,
    brk: piece.brk,
  });
  return out;
}

/** Жадный набор кусков по строкам: следующий идёт в строку, пока влезает. */
function fill(pieces: Piece[], spans: InlineSpan[], measure: Measure, width: number): Piece[][] {
  const lines: Piece[][] = [];
  let current: Piece[] = [];
  let filled = 0;
  for (const piece of pieces) {
    const gap = current.length ? current[current.length - 1].gap : 0;
    if (filled + gap + piece.width <= width + EPS) {
      filled += gap + piece.width;
      current.push(piece);
      if (piece.brk) {
        lines.push(current);
        current = [];
        filled = 0;
      }
      continue;
    }
    if (current.length) {
      lines.push(current);
      current = [];
    }
    if (piece.width <= width + EPS) {
      filled = piece.width;
      current.push(piece);
    } else {
      const chunks = splitOverlong(piece, spans[piece.span].text, width, measure);
      chunks.forEach((chunk, at) => {
        if (at < chunks.length - 1) lines.push([chunk]);
        else {
          filled = chunk.width;
          current.push(chunk);
        }
      });
    }
    if (piece.brk && current.length) {
      lines.push(current);
      current = [];
      filled = 0;
    }
  }
  if (current.length) lines.push(current);
  return lines;
}

/** Верстает текст рамки в ширину `width`: строки и места кусков. */
function layOut(
  spans: InlineSpan[],
  offsets: number[],
  width: number,
  align: TextAlign,
  rtl: boolean,
  measure: Measure,
): LaidLine[] {
  const rows = fill(piecesOf(spans, measure), spans, measure, width);
  const count = rows.length;
  return rows.map((row, index) => {
    const endsParagraph = index + 1 === count || row[row.length - 1].brk;
    let natural = 0;
    let stretchable = 0;
    row.forEach((piece, at) => {
      natural += piece.width;
      if (at === 0) return;
      const previous = row[at - 1];
      natural += previous.gap;
      // Растяжимый промежуток — только после настоящего слова: ведущий
      // отступ абзаца растягивать незачем.
      if (previous.gap > 0 && previous.end > previous.start) stretchable++;
    });
    const justify = align === 'justify' && !endsParagraph && stretchable > 0 && !rtl;
    const extra = justify ? Math.max(0, width - natural) / stretchable : 0;
    const effective = rtl && (align === 'left' || align === 'justify') ? 'right' : align;
    const start =
      effective === 'center' ? Math.max(0, width - natural) / 2 : effective === 'right' ? width - natural : 0;
    const pieces: LaidPiece[] = [];
    let x = start;
    row.forEach((piece, at) => {
      if (at > 0) {
        const previous = row[at - 1];
        const stretched = justify && previous.gap > 0 && previous.end > previous.start;
        x += previous.gap + (stretched ? extra : 0);
      }
      pieces.push({
        span: piece.span,
        from: offsets[piece.span] + piece.start,
        to: offsets[piece.span] + piece.end,
        text: spans[piece.span].text.slice(piece.start, piece.end),
        x,
        width: piece.width,
      });
      x += piece.width;
    });
    if (rtl) {
      // Строка справа налево: первый кусок стоит у правого края.
      const right = effective === 'center' ? (width + natural) / 2 : width;
      let cursor = right;
      pieces.forEach((piece, at) => {
        if (at > 0) cursor -= row[at - 1].gap;
        cursor -= piece.width;
        piece.x = cursor;
      });
    }
    return {
      pieces,
      from: pieces.length ? pieces[0].from : offsets[row[0].span] + row[0].start,
      to: pieces.length ? pieces[pieces.length - 1].to : offsets[row[0].span] + row[0].end,
    };
  });
}

/** Тот же ли текст и то же ли оформление: прогоны не тронуты. */
function sameSpans(a: InlineSpan[], b: InlineSpan[]): boolean {
  if (a.length !== b.length) return false;
  return a.every((span, index) => {
    const other = b[index];
    return (
      span.text === other.text &&
      span.font === other.font &&
      span.size === other.size &&
      span.bold === other.bold &&
      span.italic === other.italic &&
      span.superscript === other.superscript &&
      span.subscript === other.subscript &&
      span.color === other.color &&
      span.rise === other.rise &&
      span.underline === other.underline
    );
  });
}

/**
 * Ничего ли человек не менял: рамку открыли и закрыли без правки.
 *
 * Ядро переписывает рамку целиком, и «тот же текст» — это другая вёрстка:
 * переносы строк и высота считаются заново. Поэтому такую правку отправлять
 * нельзя — документ изменится, а человек ничего менять не хотел.
 */
function untouchedFrame(
  spans: InlineSpan[],
  pristine: InlineSpan[],
  now: { rect: ViewRect; align: TextAlign; step: number; baseline0: number },
  frame: TextFrameInfo,
): boolean {
  if (!sameSpans(spans, pristine)) return false;
  if (now.align !== frame.alignment) return false;
  if (Math.abs(now.step - frame.lineHeight) > 0.05) return false;
  if (Math.abs(now.baseline0 - frame.firstBaseline) > 0.05) return false;
  const box = frame.bbox;
  if (Math.abs(now.rect.left - box.left) > 0.05) return false;
  if (Math.abs(now.rect.top - box.top) > 0.05) return false;
  if (Math.abs(now.rect.width - box.width) > 0.05) return false;
  if (Math.abs(now.rect.height - box.height) > 0.05) return false;
  return true;
}

// ---------------------------------------------------------------------------
// Редактор
// ---------------------------------------------------------------------------

type StyleChange = Partial<TextStyle> & { underline?: boolean };

type Drag = {
  kind: 'move' | 'resize';
  hx: -1 | 0 | 1;
  hy: -1 | 0 | 1;
  x: number;
  y: number;
  rect: ViewRect;
  step: number;
  baseline: number;
};

export interface TextFrameEditorProps {
  /** Лист в ленте просмотрщика: где он стоит, в пикселях. */
  box: SheetBox;
  scale: number;
  page: number;
  /** Рамка страницы; `null` — новая рамка («Добавить текст»). */
  frame: TextFrameInfo | null;
  /** Начальная рамка в пунктах страницы. */
  rect: ViewRect;
  /** Чем открыли: выделен контейнер или сразу набор. */
  startMode: 'border' | 'text';
  /** Куда пришёлся щелчок (пункты страницы): туда и встаёт каретка. */
  caretAt?: { x: number; y: number } | null;
  /** Остальные рамки страницы: к их краям и центрам прилипает рамка. */
  neighbors: TextFrameInfo[];
  pageSize: { width: number; height: number };
  /** Оформление новой рамки. */
  initialStyle: TextStyle;
  /**
   * Текст, с которым открывают рамку: распознанный по картинке страницы.
   * `undefined` — рамка открывается своим текстом.
   */
  initialText?: string;
  onCommit: (edit: TextFrameEdit) => void;
  onCancel: () => void;
}

export function TextFrameEditor({
  box,
  scale,
  page,
  frame,
  rect: startRect,
  startMode,
  caretAt = null,
  neighbors,
  pageSize,
  initialStyle,
  initialText,
  onCommit,
  onCancel,
}: TextFrameEditorProps) {
  const { t } = useLang();
  const installed = useSystemFonts();
  const shell = useRef<HTMLDivElement>(null);
  const field = useRef<HTMLTextAreaElement>(null);
  const fontRef = useRef<HTMLButtonElement>(null);

  // Повёрнутая строка: текст идёт снизу вверх или сверху вниз, и стороны
  // рамки меняются местами. В абзац её не склеить, поэтому ядро отдаёт её
  // отдельной рамкой-строкой.
  const angle = frame?.angle ?? 0;
  const turned = angle === 90 || angle === 270;
  const rtl = frame?.rtl ?? false;

  const [spans, setSpans] = useState<InlineSpan[]>(() => {
    // Распознанный текст ложится в оформление рамки: тот же шрифт, кегль и
    // цвет, какие были у блока.
    if (initialText === undefined) return initialSpans(frame);
    const seed = frameStyle(frame) ?? initialTyping(frame, initialStyle);
    return initialText ? [{ ...seed, text: initialText }] : [];
  });
  // Прогоны, с которыми рамку открыли: по ним видно, что человек ничего не
  // менял, и такую правку не надо отправлять в ядро.
  const pristine = useRef<InlineSpan[]>(spans);
  const [typing, setTyping] = useState<InlineSpan>(() => initialTyping(frame, initialStyle));
  const [rect, setRect] = useState<ViewRect>(startRect);
  const [align, setAlign] = useState<TextAlign>(frame?.alignment ?? 'left');
  const [lineHeight, setLineHeight] = useState<number | null>(frame ? frame.lineHeight : null);
  const [firstBaseline, setFirstBaseline] = useState<number | null>(frame ? frame.firstBaseline : null);
  // Абзац в колонке двигает блоки ниже; ячейка таблицы и свободная надпись — нет.
  const [shift, setShift] = useState(frame ? frame.kind === 'paragraph' : false);
  // Высота под текст — пока человек не потянул верхний или нижний край сам.
  const [autoHeight, setAutoHeight] = useState(!turned);
  // У новой рамки высота не меньше протянутой, пока не меняли ширину.
  const [floor, setFloor] = useState(frame ? 0 : startRect.height);
  const [mode, setMode] = useState<'border' | 'text'>(startMode);
  const [sel, setSel] = useState({ from: 0, to: 0 });
  // История набора: своя отмена браузера в контролируемом поле не работает.
  const history = useTextHistory();
  const [guides, setGuides] = useState<number[]>([]);
  const [blink, setBlink] = useState(true);
  const done = useRef(false);

  // --- Производные величины ---------------------------------------------------

  const text = useMemo(() => spans.map((span) => span.text).join(''), [spans]);
  const offsets = useMemo(() => {
    const out: number[] = [];
    let at = 0;
    for (const span of spans) {
      out.push(at);
      at += span.text.length;
    }
    return out;
  }, [spans]);
  const base = useMemo(() => dominant(spans) ?? typing, [spans, typing]);
  const baseSize = base.size > 0 ? base.size : 11;
  const step = lineHeight ?? baseSize * 1.2;
  // Всё, что связано с текстом, считается в системе текста: у повёрнутой
  // строки длина — это высота рамки, а высота строки — её ширина.
  const innerWidth = turned ? rect.height : rect.width;
  const lines = useMemo(
    () =>
      layOut(spans, offsets, innerWidth, align, rtl, (index, piece) => measure(fontOf(spans[index], installed), piece)),
    [spans, offsets, innerWidth, align, rtl, installed],
  );
  const metrics = fontBox(fontOf(base, installed), baseSize);
  const baseline0 = firstBaseline ?? Math.max(0.1, (step - (metrics.ascent + metrics.descent)) / 2 + metrics.ascent);
  // Верх первой строки: содержимое шрифта стоит посередине полосы строки.
  const top0 = baseline0 - (step - (metrics.ascent + metrics.descent)) / 2 - metrics.ascent;
  const textHeight = lines.length ? baseline0 + (lines.length - 1) * step + metrics.descent : 0;
  // В авто-режиме рамка растёт под текст: её высота — высота самого текста.
  // Считать её «строки × интерлиньяж» нельзя: интерлиньяж и сумма ascent+descent
  // шрифта редко совпадают, и рамка считалась переполненной сама, без правки.
  const innerHeight = autoHeight ? Math.max(floor, textHeight) : turned ? rect.width : rect.height;
  const outerWidth = turned ? innerHeight : rect.width;
  const outerHeight = turned ? innerWidth : innerHeight;
  const overflow = textHeight > innerHeight + EPS;
  // В файл уходит тесная высота: по ней ядро считает, на сколько сдвинуть блоки
  // ниже. Рамка на экране на полстроки выше — иначе последняя строка упиралась
  // бы в край, — но сдвиг от этого зазора зависеть не должен.
  const commitHeight = autoHeight ? Math.max(textHeight, 0.01) : rect.height;

  // Обработчики на документе ставятся один раз, а читают самое свежее.
  const spansRef = useRef(spans);
  spansRef.current = spans;
  const typingRef = useRef(typing);
  typingRef.current = typing;
  const latest = useRef({ text, sel, rect, align, step, baseline0, shift, commitHeight, baseSize, base, mode });
  latest.current = { text, sel, rect, align, step, baseline0, shift, commitHeight, baseSize, base, mode };

  // --- Геометрия текста ------------------------------------------------------

  /** В какую строку попадает знак `index`. */
  const lineOf = (index: number): number => {
    for (let i = 0; i < lines.length; i++) if (index <= lines[i].to) return i;
    return Math.max(0, lines.length - 1);
  };

  /** Где на строке стоит граница перед знаком `index`. */
  const caretX = (lineIndex: number, index: number): number => {
    const line = lines[lineIndex];
    if (!line || line.pieces.length === 0) return 0;
    let piece = line.pieces.find((item) => index >= item.from && index <= item.to);
    let at = index;
    if (!piece) {
      // Пробелы в конце строки не рисуются: каретка после них — у конца слова.
      piece = index < line.pieces[0].from ? line.pieces[0] : line.pieces[line.pieces.length - 1];
      at = index < piece.from ? piece.from : piece.to;
    }
    const offset = Math.min(Math.max(at - piece.from, 0), piece.text.length);
    const prefix = measure(fontOf(spans[piece.span], installed), piece.text.slice(0, offset));
    return rtl ? piece.x + piece.width - prefix : piece.x + prefix;
  };

  /** Ближайшая граница между знаками к точке в системе текста. */
  const hit = (x: number, y: number): number => {
    if (lines.length === 0) return 0;
    const index = Math.min(lines.length - 1, Math.max(0, Math.floor((y - top0) / step)));
    const line = lines[index];
    if (line.pieces.length === 0) return line.from;
    let best = line.pieces[0].from;
    let distance = Number.POSITIVE_INFINITY;
    for (const piece of line.pieces) {
      const font = fontOf(spans[piece.span], installed);
      let offset = 0;
      const consider = (at: number, position: number) => {
        const gap = Math.abs(position - x);
        if (gap < distance) {
          distance = gap;
          best = piece.from + at;
        }
      };
      for (const ch of piece.text) {
        const prefix = measure(font, piece.text.slice(0, offset));
        consider(offset, rtl ? piece.x + piece.width - prefix : piece.x + prefix);
        offset += ch.length;
      }
      const whole = measure(font, piece.text);
      consider(offset, rtl ? piece.x + piece.width - whole : piece.x + whole);
    }
    return best;
  };

  /** Точка страницы (пункты) → система текста. */
  const toText = (px: number, py: number) => {
    const sx = px - rect.left - outerWidth / 2;
    const sy = py - rect.top - outerHeight / 2;
    const rad = (angle * Math.PI) / 180;
    return {
      x: sx * Math.cos(rad) - sy * Math.sin(rad) + innerWidth / 2,
      y: sx * Math.sin(rad) + sy * Math.cos(rad) + innerHeight / 2,
    };
  };

  const fromClient = (clientX: number, clientY: number) => {
    // `box` — место листа внутри ленты, а `clientX` — в окне: вычитать их друг
    // из друга нельзя, иначе каретка встаёт со сдвигом на прокрутку и поля
    // ленты. Смещение берём у самой рамки: её левый верх стоит в пункте
    // `rect.left`, `rect.top` страницы.
    const own = shell.current?.getBoundingClientRect();
    if (!own) return toText((clientX - box.left) / scale, (clientY - box.top) / scale);
    return toText((clientX - own.left) / scale + rect.left, (clientY - own.top) / scale + rect.top);
  };

  const selectionRects = useMemo(() => {
    const from = Math.min(sel.from, sel.to);
    const to = Math.max(sel.from, sel.to);
    if (from === to) return [];
    const out: { key: number; left: number; top: number; width: number }[] = [];
    lines.forEach((line, index) => {
      const start = Math.max(from, line.from);
      const end = Math.min(to, line.to);
      if (start >= end) return;
      const a = caretX(index, start);
      const b = caretX(index, end);
      out.push({ key: index, left: Math.min(a, b), top: top0 + index * step, width: Math.abs(b - a) });
    });
    return out;
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [sel, lines, spans, installed, top0, step]);

  // --- Выделение и набор -----------------------------------------------------

  const select = (from: number, to: number) => {
    const el = field.current;
    const limit = latest.current.text.length;
    const a = Math.max(0, Math.min(limit, from));
    const b = Math.max(0, Math.min(limit, to));
    if (el) el.setSelectionRange(Math.min(a, b), Math.max(a, b), a <= b ? 'forward' : 'backward');
    setSel({ from: Math.min(a, b), to: Math.max(a, b) });
    if (a === b) {
      // Стиль набора — по знаку перед кареткой.
      const span = spanAt(spansRef.current, Math.max(0, a - 1));
      if (span) {
        typingRef.current = span;
        setTyping(span);
      }
    }
  };

  /** Выделение в поле ввода изменилось — перерисовываем каретку и выделение. */
  const sync = () => {
    const el = field.current;
    if (!el) return;
    const from = el.selectionStart;
    const to = el.selectionEnd;
    setSel({ from, to });
    if (from === to && from !== latest.current.sel.from) {
      const span = spanAt(spansRef.current, Math.max(0, from - 1));
      if (span) {
        typingRef.current = span;
        setTyping(span);
      }
    }
  };

  /** Поле ввода изменилось: по разнице текста правим прогоны. */
  const applyText = (next: string) => {
    const prev = latest.current.text;
    if (next === prev) return;
    let from = 0;
    const limit = Math.min(prev.length, next.length);
    while (from < limit && prev.charCodeAt(from) === next.charCodeAt(from)) from++;
    let endPrev = prev.length;
    let endNext = next.length;
    while (endPrev > from && endNext > from && prev.charCodeAt(endPrev - 1) === next.charCodeAt(endNext - 1)) {
      endPrev--;
      endNext--;
    }
    // Граница разницы не должна разрезать суррогатную пару.
    if (from > 0 && isHigh(prev.charCodeAt(from - 1))) from--;
    if (endPrev < prev.length && isLow(prev.charCodeAt(endPrev))) {
      endPrev++;
      endNext++;
    }
    const updated = replaceRange(spansRef.current, from, endPrev, next.slice(from, endNext), typingRef.current);
    spansRef.current = updated;
    setSpans(updated);
  };

  /** Отмена набора: прежний текст и каретка в его конце. */
  const restore = (value: string) => {
    applyText(value);
    // Каретка — в конец возвращённого текста: отмена должна быть видна сразу.
    select(value.length, value.length);
  };

  const styleSpan = sel.from === sel.to ? typing : (spanAt(spans, Math.min(sel.from, sel.to)) ?? typing);
  const panelStyle: TextStyle = {
    font: familyOfFont(styleSpan.font, installed),
    size: styleSpan.size > 0 ? styleSpan.size : baseSize,
    bold: styleSpan.bold,
    italic: styleSpan.italic,
    color: styleSpan.color || base.color,
  };

  const restyle = (span: InlineSpan, change: StyleChange): InlineSpan => {
    const family = change.font ?? familyOfFont(span.font, installed);
    const bold = change.bold ?? span.bold;
    const italic = change.italic ?? span.italic;
    // Начертание сменилось — исходный шрифт страницы больше не годится: вернуть
    // ему текст значило бы нарисовать не то, что выбрал человек. Кегль, цвет и
    // подчёркивание шрифта не касаются, и ссылка на него остаётся.
    const otherFace =
      bold !== span.bold ||
      italic !== span.italic ||
      (change.font !== undefined && change.font !== familyOfFont(span.font, installed));
    return {
      ...span,
      font: fontName(family, bold, italic),
      bold,
      italic,
      size: change.size ?? span.size,
      color: change.color ?? span.color,
      underline: change.underline ?? span.underline,
      ...(otherFace
        ? {
            fontResourceName: undefined,
            fontObjectId: undefined,
            originalHorizontalScale: undefined,
            originalCharSpacing: undefined,
            originalWordSpacing: undefined,
          }
        : {}),
    };
  };

  /** Оформление: к выделенному тексту, а без выделения — к тому, что наберут. */
  const changeStyle = (change: StyleChange) => {
    const from = Math.min(sel.from, sel.to);
    const to = Math.max(sel.from, sel.to);
    const whole = spansRef.current.length === 0 || (from === 0 && to >= latest.current.text.length);
    if (from === to) {
      const next = restyle(typingRef.current, change);
      typingRef.current = next;
      setTyping(next);
    } else {
      let at = 0;
      const next = mergeSpans(
        splitAt(splitAt(spansRef.current, from), to).map((span) => {
          const start = at;
          at += span.text.length;
          return start >= from && at <= to ? restyle(span, change) : span;
        }),
      );
      spansRef.current = next;
      setSpans(next);
    }
    if (change.size !== undefined && change.size > 0 && whole) {
      // Кегль всего текста сменился: шаг строк и первую базовую линию держим
      // в той же пропорции, иначе строки налезли бы друг на друга.
      const before = baseSize;
      setLineHeight((current) => (current === null ? null : (current * (change.size as number)) / before));
      setFirstBaseline(null);
    }
  };

  const applyFormat = (command: FormatCommand) => {
    switch (command.kind) {
      case 'bold':
        changeStyle({ bold: !styleSpan.bold });
        break;
      case 'italic':
        changeStyle({ italic: !styleSpan.italic });
        break;
      case 'align':
        setAlign(command.align);
        break;
      case 'size':
        changeStyle({ size: nextSize(panelStyle.size, command.step, command.by) });
        break;
      case 'font':
        openDropdown(fontRef.current);
        break;
    }
  };

  // --- Запись и отмена -------------------------------------------------------

  const commit = () => {
    if (done.current) return;
    done.current = true;
    const now = latest.current;
    // Протянул рамку и передумал — на листе ничего не остаётся.
    if (!frame && !now.text.trim()) {
      onCancel();
      return;
    }
    // Ничего не менял — документ не трогаем: ядро переписало бы рамку «тем же
    // текстом», а это лишняя правка файла и лишний шум в истории документа.
    if (frame && untouchedFrame(spansRef.current, pristine.current, now, frame)) {
      onCancel();
      return;
    }
    onCommit({
      page,
      frame: frame?.id ?? '',
      spans: now.text.trim() ? spansRef.current : [],
      bbox: { ...now.rect, height: now.commitHeight },
      alignment: now.align,
      fontSize: now.baseSize,
      color: now.base.color,
      lineHeight: now.step,
      firstBaseline: now.baseline0,
      shiftFollowing: now.shift,
    });
  };

  const cancel = () => {
    if (done.current) return;
    done.current = true;
    onCancel();
  };

  /** Delete в выделенном контейнере: блок удаляется, блоки ниже поднимаются. */
  const remove = () => {
    if (done.current) return;
    done.current = true;
    if (!frame) {
      onCancel();
      return;
    }
    onCommit({
      page,
      frame: frame.id,
      spans: [],
      // Высота 0,01 pt — не ноль (ядро отвергает рамку без высоты), а блоки
      // ниже сдвигаются на всю прежнюю высоту удалённого блока.
      bbox: { ...latest.current.rect, height: 0.01 },
      alignment: frame.alignment,
      fontSize: frame.fontSize,
      color: frame.color,
      lineHeight: frame.lineHeight,
      firstBaseline: frame.firstBaseline,
      shiftFollowing: latest.current.shift,
    });
  };

  const commitRef = useRef(commit);
  commitRef.current = commit;
  const cancelRef = useRef(cancel);
  cancelRef.current = cancel;

  const toBorder = () => {
    setMode('border');
    field.current?.blur();
    shell.current?.focus();
  };

  // --- Перетаскивание и ручки ------------------------------------------------

  const candidates = useMemo(() => {
    const out: number[] = [];
    if (frame) out.push(frame.columnBounds.left, frame.columnBounds.right);
    for (const other of neighbors) {
      if (frame && other.id === frame.id) continue;
      out.push(other.bbox.left, other.bbox.left + other.bbox.width / 2, other.bbox.left + other.bbox.width);
    }
    return out;
  }, [frame, neighbors]);

  /** Примагничивает координату к ближайшей направляющей. */
  const snapOne = (value: number) => {
    let best: number | null = null;
    let distance = SNAP / scale;
    for (const candidate of candidates) {
      const gap = Math.abs(candidate - value);
      if (gap <= distance) {
        distance = gap;
        best = candidate;
      }
    }
    return best === null ? { x: value, guide: null } : { x: best, guide: best };
  };

  /** Примагничивает рамку за левый или правый край — что ближе. */
  const snapPair = (left: number, right: number) => {
    const first = snapOne(left);
    if (first.guide !== null) return { left: first.x, guide: first.guide };
    const second = snapOne(right);
    if (second.guide !== null) return { left: second.x - (right - left), guide: second.guide };
    return { left, guide: null };
  };

  const drag = useRef<Drag | null>(null);
  const dragRaf = useRef<number | null>(null);
  const dragQueued = useRef<{ x: number; y: number; shift: boolean } | null>(null);

  const begin = (kind: Drag['kind'], hx: -1 | 0 | 1 = 0, hy: -1 | 0 | 1 = 0) => (event: React.PointerEvent) => {
    if (event.button !== 0) return;
    event.preventDefault();
    event.stopPropagation();
    event.currentTarget.setPointerCapture(event.pointerId);
    drag.current = { kind, hx, hy, x: event.clientX, y: event.clientY, rect, step, baseline: baseline0 };
    if (mode !== 'border') toBorder();
    else shell.current?.focus();
  };

  const applyDrag = (point: { x: number; y: number; shift: boolean }) => {
    const state = drag.current;
    if (!state) return;
    const dx = (point.x - state.x) / scale;
    const dy = (point.y - state.y) / scale;
    const shown: number[] = [];

    if (state.kind === 'move') {
      const left = state.rect.left + dx;
      const snapped = snapPair(left, left + state.rect.width);
      if (snapped.guide !== null) shown.push(snapped.guide);
      setRect({ ...state.rect, left: snapped.left, top: state.rect.top + dy });
      setGuides(shown);
      return;
    }

    const { hx, hy } = state;
    let left = state.rect.left;
    let right = state.rect.left + state.rect.width;
    let top = state.rect.top;
    let bottom = state.rect.top + state.rect.height;
    if (hx < 0) {
      left = Math.min(right - MIN_WIDTH, left + dx);
      const snapped = snapOne(left);
      left = snapped.x;
      if (snapped.guide !== null) shown.push(snapped.guide);
    } else if (hx > 0) {
      right = Math.max(left + MIN_WIDTH, right + dx);
      const snapped = snapOne(right);
      right = snapped.x;
      if (snapped.guide !== null) shown.push(snapped.guide);
    }
    if (hy < 0) top = Math.min(bottom - MIN_HEIGHT, top + dy);
    else if (hy > 0) bottom = Math.max(top + MIN_HEIGHT, bottom + dy);

    let width = right - left;
    let height = bottom - top;
    let factor = 1;
    if (hx !== 0 && hy !== 0 && point.shift) {
      // Угол с Shift: ширина и кегль растут разом, противоположный угол стоит.
      factor = Math.max(width / Math.max(state.rect.width, EPS), height / Math.max(state.rect.height, EPS));
      width = state.rect.width * factor;
      height = state.rect.height * factor;
      // Противоположный угол стоит на месте: сдвигается только тот, за который тянут.
      if (hx < 0) left = right - width;
      if (hy < 0) top = bottom - height;
      shown.length = 0;
    }

    setRect({ left, top, width, height });
    setGuides(shown);
    // Ширину тянули — высота под текст; верх или низ — высоту задал человек.
    setAutoHeight(!turned && (hy === 0 || point.shift));
    if (hx !== 0) setFloor(0);
    if (factor !== 1) {
      setLineHeight(state.step * factor);
      setFirstBaseline(state.baseline * factor);
      const scaled = spansRef.current.map((span) => ({ ...span, size: span.size * factor }));
      spansRef.current = scaled;
      setSpans(scaled);
      const typed = { ...typingRef.current, size: typingRef.current.size * factor };
      typingRef.current = typed;
      setTyping(typed);
    }
  };

  const onDragMove = (event: React.PointerEvent) => {
    if (!drag.current) return;
    event.stopPropagation();
    dragQueued.current = { x: event.clientX, y: event.clientY, shift: event.shiftKey };
    // Перенос строк пересчитывается раз в кадр, а не на каждое движение мыши.
    if (dragRaf.current === null) {
      dragRaf.current = window.requestAnimationFrame(() => {
        dragRaf.current = null;
        if (dragQueued.current) applyDrag(dragQueued.current);
      });
    }
  };

  const onDragEnd = (event: React.PointerEvent) => {
    if (!drag.current) return;
    if (dragRaf.current !== null) {
      window.cancelAnimationFrame(dragRaf.current);
      dragRaf.current = null;
    }
    if (dragQueued.current) applyDrag(dragQueued.current);
    dragQueued.current = null;
    drag.current = null;
    setGuides([]);
    event.currentTarget.releasePointerCapture(event.pointerId);
  };

  const dragHandlers = { onPointerMove: onDragMove, onPointerUp: onDragEnd, onPointerCancel: onDragEnd };

  // --- Мышь в тексте ---------------------------------------------------------

  // Счётчик щелчков свой: `preventDefault` на `pointerdown` гасит `mousedown`,
  // а с ним пропадает и `detail` — номер щелчка в браузере.
  const clicks = useRef({ count: 0, time: 0, x: 0, y: 0 });
  const selectDrag = useRef<number | null>(null);
  const selectRaf = useRef<number | null>(null);
  const selectQueued = useRef<{ x: number; y: number } | null>(null);

  const wordAt = (index: number): [number, number] => {
    const word = (at: number) => at >= 0 && at < text.length && !isSpace(text[at]);
    let start = Math.min(index, text.length - 1);
    if (start < 0) return [0, 0];
    if (!word(start) && word(start - 1)) start--;
    let from = start;
    while (word(from - 1)) from--;
    let to = start + 1;
    while (word(to)) to++;
    return [from, to];
  };

  const extend = (point: { x: number; y: number }) => {
    const anchor = selectDrag.current;
    if (anchor === null) return;
    const at = fromClient(point.x, point.y);
    const index = hit(at.x, at.y);
    select(anchor, index);
  };

  const onAreaDown = (event: React.PointerEvent<HTMLDivElement>) => {
    if (event.button !== 0) return;
    event.preventDefault();
    event.stopPropagation();
    event.currentTarget.setPointerCapture(event.pointerId);
    const near = Math.abs(event.clientX - clicks.current.x) <= 4 && Math.abs(event.clientY - clicks.current.y) <= 4;
    const count = near && event.timeStamp - clicks.current.time < 500 ? clicks.current.count + 1 : 1;
    clicks.current = { count, time: event.timeStamp, x: event.clientX, y: event.clientY };
    const at = fromClient(event.clientX, event.clientY);
    const index = hit(at.x, at.y);
    if (mode !== 'text') setMode('text');
    field.current?.focus();
    selectDrag.current = null;
    if (count >= 4) select(0, text.length);
    else if (count === 3) {
      const line = lines[lineOf(index)];
      select(line.from, line.to);
    } else if (count === 2) {
      const [from, to] = wordAt(index);
      select(from, to);
    } else {
      select(index, index);
      selectDrag.current = index;
    }
  };

  const onAreaMove = (event: React.PointerEvent<HTMLDivElement>) => {
    if (selectDrag.current === null) return;
    event.stopPropagation();
    selectQueued.current = { x: event.clientX, y: event.clientY };
    if (selectRaf.current === null) {
      selectRaf.current = window.requestAnimationFrame(() => {
        selectRaf.current = null;
        if (selectQueued.current) extend(selectQueued.current);
      });
    }
  };

  const onAreaUp = (event: React.PointerEvent<HTMLDivElement>) => {
    if (selectDrag.current === null) return;
    if (selectRaf.current !== null) {
      window.cancelAnimationFrame(selectRaf.current);
      selectRaf.current = null;
    }
    if (selectQueued.current) extend(selectQueued.current);
    selectQueued.current = null;
    selectDrag.current = null;
    event.currentTarget.releasePointerCapture(event.pointerId);
  };

  // --- Клавиатура -----------------------------------------------------------

  const onFieldKeyDown = (event: React.KeyboardEvent<HTMLTextAreaElement>) => {
    event.stopPropagation();
    if (event.nativeEvent.isComposing) return;
    const ctrl = event.ctrlKey || event.metaKey;
    const command = formatCommand(event);
    if (command) {
      event.preventDefault();
      applyFormat(command);
      return;
    }
    // Ctrl+Z в поле отменяет набор, а не правку документа: сочетание
    // принадлежит полю.
    if (undoInField(event, history, text, restore)) return;
    if (ctrl && !event.altKey && event.code === 'KeyA') {
      event.preventDefault();
      select(0, text.length);
      return;
    }
    if (ctrl && !event.altKey && event.code === 'KeyU') {
      event.preventDefault();
      changeStyle({ underline: !styleSpan.underline });
      return;
    }
    if (ctrl && !event.altKey && event.code === 'KeyJ') {
      event.preventDefault();
      setAlign('justify');
      return;
    }
    if (event.key === 'Escape') {
      event.preventDefault();
      toBorder();
      return;
    }
    // Enter — записать, Shift+Enter — новая строка: так привыкли все
    // мессенджеры и почта, а Ctrl+Enter из Word никто не помнит.
    if (event.key === 'Enter' && !event.shiftKey) {
      event.preventDefault();
      commit();
    }
  };

  const onShellKeyDown = (event: React.KeyboardEvent<HTMLDivElement>) => {
    if (mode !== 'border') return;
    event.stopPropagation();
    const shiftPt = event.shiftKey ? 10 : 1;
    const moves: Record<string, [number, number]> = {
      ArrowLeft: [-shiftPt, 0],
      ArrowRight: [shiftPt, 0],
      ArrowUp: [0, -shiftPt],
      ArrowDown: [0, shiftPt],
    };
    const move = moves[event.key];
    if (move) {
      event.preventDefault();
      setRect((current) => ({ ...current, left: current.left + move[0], top: current.top + move[1] }));
      return;
    }
    if (event.key === 'Delete' || event.key === 'Backspace') {
      event.preventDefault();
      remove();
      return;
    }
    if (event.key === 'Escape') {
      event.preventDefault();
      cancel();
      return;
    }
    if (event.key === 'Enter') {
      event.preventDefault();
      commit();
    }
  };

  // --- Эффекты --------------------------------------------------------------

  useEffect(() => {
    if (startMode === 'text') {
      const at = caretAt ? toText(caretAt.x, caretAt.y) : null;
      const index = at ? hit(at.x, at.y) : latest.current.text.length;
      select(index, index);
      field.current?.focus();
    } else {
      shell.current?.focus();
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    const timer = window.setInterval(() => setBlink((value) => !value), 530);
    return () => window.clearInterval(timer);
  }, []);

  useEffect(() => setBlink(true), [sel.from, sel.to]);

  // Щелчок вне рамки — это «готово», как в любом редакторе. Слушаем нажатие, а
  // не потерю фокуса: кнопки панели фокус тоже забирают, и по `blur` рамка
  // закрывалась бы при попытке выбрать цвет.
  useEffect(() => {
    const onDown = (event: PointerEvent) => {
      const target = event.target as HTMLElement | null;
      if (!target || typeof target.closest !== 'function') return;
      if (shell.current?.contains(target)) return;
      // Раскрытый список шрифтов или кегля стоит в портале — это не «мимо».
      if (target.closest('[data-floating-list]')) return;
      // Фаза перехвата: просмотрщик не успевает начать новую рамку тем же щелчком.
      event.preventDefault();
      event.stopPropagation();
      commitRef.current();
    };
    window.addEventListener('pointerdown', onDown, true);
    return () => window.removeEventListener('pointerdown', onDown, true);
  }, []);

  // Escape с фокусом вне рамки — отмена. Внутри рамки клавишу разбирает она
  // сама: в наборе это переход к выделенному контейнеру.
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      const target = event.target as Node | null;
      if (target && shell.current?.contains(target)) return;
      event.preventDefault();
      event.stopPropagation();
      cancelRef.current();
    };
    document.addEventListener('keydown', onKey, true);
    return () => document.removeEventListener('keydown', onKey, true);
  }, []);

  // Курсор возвращается в текст после выбора в панели — шрифта, кегля, цвета.
  useEffect(() => {
    const onChange = (event: Event) => {
      const target = event.target as HTMLElement | null;
      if (target?.closest?.('[data-text-style]') && latest.current.mode === 'text') field.current?.focus();
    };
    document.addEventListener('change', onChange);
    return () => document.removeEventListener('change', onChange);
  }, []);

  // --- Отрисовка ------------------------------------------------------------

  const left = box.left + rect.left * scale;
  const top = box.top + rect.top * scale;
  const width = outerWidth * scale;
  const height = outerHeight * scale;
  const caretLine = mode === 'text' && sel.from === sel.to ? lineOf(sel.from) : -1;
  const caretLeft = caretLine >= 0 ? caretX(caretLine, sel.from) : 0;
  const caretTop = caretLine >= 0 ? top0 + caretLine * step : 0;
  const panelAbove = rect.top * scale > 44;

  const layer: CSSProperties = turned
    ? {
        left: '50%',
        top: '50%',
        width: innerWidth * scale,
        height: innerHeight * scale,
        transform: `translate(-50%, -50%) rotate(${-angle}deg)`,
      }
    : { left: 0, top: 0, width: innerWidth * scale, height: innerHeight * scale };

  const toggle = (active: boolean, title: string, icon: ReactNode, onClick: () => void) => (
    <Tooltip label={title}>
      <button
        type="button"
        aria-label={title}
        aria-pressed={active}
        onPointerDown={hold}
        onClick={onClick}
        className={clsx(
          'flex h-7 w-7 items-center justify-center rounded transition-colors',
          active ? 'bg-accent-fill text-accent-fg' : 'text-secondary hover:bg-raised',
        )}
      >
        {icon}
      </button>
    </Tooltip>
  );

  const edge = (style: CSSProperties) => (
    <div className="absolute cursor-move" style={style} onPointerDown={begin('move')} {...dragHandlers} />
  );

  return (
    <div
      ref={shell}
      tabIndex={-1}
      onKeyDown={onShellKeyDown}
      // Двойной щелчок по рамке в выделенном контейнере — набор. По тексту
      // это делает первый же щелчок, а по ободку и ручкам — этот обработчик.
      onDoubleClick={() => {
        if (latest.current.mode !== 'border') return;
        setMode('text');
        field.current?.focus();
      }}
      className="pointer-events-auto absolute z-40 outline-none"
      style={{ left, top, width, height }}
    >
      {/* Направляющие: тонкая линия до краёв страницы. */}
      {guides.map((x) => (
        <span
          key={x}
          className="pointer-events-none absolute w-px bg-accent-strong"
          style={{ left: (x - rect.left) * scale - 0.5, top: -rect.top * scale, height: pageSize.height * scale }}
        />
      ))}

      <div className="absolute" style={layer}>
        {/* Непрозрачная подложка закрывает старый текст, пока набирают новый. */}
        <div className="absolute inset-0 bg-white" />

        {selectionRects.map((item) => (
          <span
            key={item.key}
            className="pointer-events-none absolute bg-accent/25"
            style={{
              left: item.left * scale,
              top: item.top * scale,
              width: item.width * scale,
              height: step * scale,
            }}
          />
        ))}

        {lines.map((line, index) =>
          line.pieces.map((piece, at) => {
            const span = spans[piece.span];
            const size = span.size > 0 ? span.size : baseSize;
            const box = fontBox(fontOf(span, installed), size);
            // Все куски строки стоят на одной базовой линии, как в ядре.
            const pieceTop = baseline0 + index * step - (step - (box.ascent + box.descent)) / 2 - box.ascent;
            return (
              <span
                key={`${index}-${at}`}
                className="absolute whitespace-pre"
                style={{
                  left: piece.x * scale,
                  top: pieceTop * scale,
                  height: step * scale,
                  fontFamily: cssOf(span, installed),
                  fontSize: size * scale,
                  fontWeight: span.bold ? 700 : 400,
                  fontStyle: span.italic ? 'italic' : 'normal',
                  lineHeight: `${step * scale}px`,
                  color: span.color || base.color,
                  textDecoration: span.underline ? 'underline' : 'none',
                  transform: span.rise ? `translateY(${-span.rise * scale}px)` : undefined,
                  direction: rtl ? 'rtl' : 'ltr',
                }}
              >
                {piece.text}
              </span>
            );
          }),
        )}

        {caretLine >= 0 && blink && (
          <span
            className="pointer-events-none absolute w-[1.5px] bg-accent-strong"
            style={{ left: caretLeft * scale, top: caretTop * scale, height: step * scale }}
          />
        )}

        {/* Поле ввода спрятано: текст, буфер обмена и отмена — в нём, а видно
            здесь. Стоит на месте каретки — там появляется окно иероглифов. */}
        <textarea
          ref={field}
          value={text}
          onChange={(event) => {
            const next = event.target.value;
            // Набор помним сами: своя отмена браузера в контролируемом поле
            // молчит (см. `app/textundo`).
            history.record(text, next);
            applyText(next);
            sync();
          }}
          onSelect={sync}
          onKeyUp={sync}
          onCompositionEnd={sync}
          onKeyDown={onFieldKeyDown}
          spellCheck={false}
          aria-label={t('editor.frame.text.aria')}
          className="pointer-events-none absolute resize-none overflow-hidden bg-transparent p-0 opacity-0 outline-none"
          style={{
            left: caretLeft * scale,
            top: caretTop * scale,
            width: 2,
            height: step * scale,
            fontSize: baseSize * scale,
            lineHeight: `${step * scale}px`,
          }}
        />

        {/* Область текста: щелчок — каретка, двойной — слово, тройной — строка. */}
        <div
          className="absolute inset-0 cursor-text"
          onPointerDown={onAreaDown}
          onPointerMove={onAreaMove}
          onPointerUp={onAreaUp}
          onPointerCancel={onAreaUp}
        />
      </div>

      {/* Рамка: сплошная акцентная; в наборе — тоньше, ручек нет. */}
      <div
        className={clsx(
          'pointer-events-none absolute inset-0',
          mode === 'border' ? 'outline outline-2 outline-accent' : 'outline outline-1 outline-accent',
        )}
      />

      {overflow && (
        <span
          className="pointer-events-none absolute inset-x-0 bottom-0 h-[3px] bg-danger"
          title={t('editor.text.overflow.title')}
        />
      )}

      {/* Внешний ободок: за любую его сторону рамку тянут целиком. */}
      {edge({ left: -RING, top: -RING, width: `calc(100% + ${RING * 2}px)`, height: RING })}
      {edge({ left: -RING, bottom: -RING, width: `calc(100% + ${RING * 2}px)`, height: RING })}
      {edge({ left: -RING, top: 0, width: RING, height: '100%' })}
      {edge({ right: -RING, top: 0, width: RING, height: '100%' })}

      {mode === 'border' &&
        GRIPS.map((grip) => (
          <button
            key={`${grip.hx}${grip.hy}`}
            type="button"
            aria-label={t('editor.frame.resize.aria')}
            title={
              grip.hx !== 0 && grip.hy !== 0
                ? t('editor.frame.resize.corner')
                : grip.hx !== 0
                  ? t('editor.frame.resize.width')
                  : t('editor.frame.resize.height')
            }
            className="absolute -translate-x-1/2 -translate-y-1/2 border border-white bg-accent shadow"
            style={{
              width: GRIP,
              height: GRIP,
              left: `${(grip.hx + 1) * 50}%`,
              top: `${(grip.hy + 1) * 50}%`,
              cursor: grip.cursor,
            }}
            onPointerDown={begin('resize', grip.hx, grip.hy)}
            {...dragHandlers}
          />
        ))}

      {/* Плавающая панель: над рамкой, а у верхнего края страницы — под ней. */}
      <div className="absolute left-0 z-10" style={panelAbove ? { bottom: height + RING + 8 } : { top: height + RING + 8 }}>
        <div
          data-text-style=""
          onPointerDown={hold}
          className="flex items-center gap-1 whitespace-nowrap rounded-lg border border-line-mid bg-base/95 px-1.5 py-1 shadow-2xl backdrop-blur"
        >
          <TextStyleBar
            value={panelStyle}
            onChange={changeStyle}
            align={false}
            lineHeight={false}
            background={false}
            fontRef={fontRef}
          />
          {toggle(
            styleSpan.underline,
            t('editor.frame.underline'),
            <Underline className="h-3.5 w-3.5" />,
            () => changeStyle({ underline: !styleSpan.underline }),
          )}

          <span className="mx-0.5 h-5 w-px bg-raised" />

          {ALIGNMENTS.map((item) => {
            const Icon = item.icon;
            return (
              <span key={item.value}>
                {toggle(align === item.value, t(item.title), <Icon className="h-3.5 w-3.5" />, () => setAlign(item.value))}
              </span>
            );
          })}

          <span className="mx-0.5 h-5 w-px bg-raised" />

          <Tooltip label={t('editor.frame.shift.hint')}>
            <button
              type="button"
              aria-pressed={shift}
              onPointerDown={hold}
              onClick={() => setShift((value) => !value)}
              className={clsx(
                'flex h-7 items-center gap-1 rounded px-1.5 text-[11px] transition-colors',
                shift ? 'bg-accent-fill text-accent-fg' : 'text-secondary hover:bg-raised',
              )}
            >
              <ArrowDownUp className="h-3.5 w-3.5" />
              {t('editor.frame.shift.button')}
            </button>
          </Tooltip>

          <span className="mx-0.5 h-5 w-px bg-raised" />

          <Tooltip label={t('editor.frame.cancel.hint')}>
            <button
              type="button"
              onPointerDown={hold}
              onClick={cancel}
              className="flex h-7 items-center gap-1 rounded px-1.5 text-[11px] text-secondary transition-colors hover:bg-raised"
            >
              <X className="h-3.5 w-3.5" />
              {t('editor.cancel')}
            </button>
          </Tooltip>
          <Tooltip label={t('editor.frame.apply.hint')}>
            <button
              type="button"
              onPointerDown={hold}
              onClick={commit}
              className="flex h-7 items-center gap-1 rounded bg-accent-fill px-2 text-[11px] font-medium text-accent-fg transition-colors hover:bg-accent-fill-hover"
            >
              <Check className="h-3.5 w-3.5" />
              {t('editor.frame.apply')}
            </button>
          </Tooltip>
        </div>
      </div>
    </div>
  );
}
