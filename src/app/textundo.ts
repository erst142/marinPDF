/**
 * Отмена набора в контролируемом поле.
 *
 * ## Почему своя история, а не браузерная
 *
 * Поле с `value={…}` не отдаёт браузеру своё содержимое: React переписывает
 * значение при каждом наборе, а вместе с перезаписью Chromium чистит
 * собственную отмену поля. Отменять становится нечего, и Ctrl+Z в поле
 * молчит — хотя правило приложения как раз такое: «в поле ввода сочетание
 * принадлежит полю, Ctrl+Z отменяет набор».
 *
 * Пока это правило держится только на браузере, оно держится наполовину:
 * сочетание поле забрало, а отменить нечего. Отсюда и жалоба, что отмена
 * работает «не сразу» — сначала надо сделать что-нибудь ещё.
 *
 * ## Что помним
 *
 * Только значение набора: это строка, а не файл, и живёт она ровно столько,
 * сколько открыто поле. Шаг — одно изменение текста, поэтому длинное слово
 * отменяется по буквам; зато предсказуемо.
 */

import { useRef, type KeyboardEvent } from 'react';

/** Сколько шагов набора помнить. */
const LIMIT = 200;

/** История набора: прежние значения и отменённые. */
export interface TextHistory {
  /** Запомнить изменение: `previous` — что было, `next` — что стало. */
  record: (previous: string, next: string) => void;
  /** Отменить набор: вернуть предыдущее значение или `undefined`. */
  undo: (current: string) => string | undefined;
  /** Вернуть отменённое: следующее значение или `undefined`. */
  redo: (current: string) => string | undefined;
  /** Есть что отменять. */
  canUndo: () => boolean;
  /** Есть что вернуть. */
  canRedo: () => boolean;
}

/**
 * История набора без привязки к React.
 *
 * Ею пользуются и поля, и значения, которые живут в сторе: стек прежних
 * значений у них один и тот же.
 */
export function createTextHistory(): TextHistory {
  const past: string[] = [];
  const future: string[] = [];
  return {
    record: (previous, next) => {
      if (previous === next) return;
      past.push(previous);
      if (past.length > LIMIT) past.shift();
      future.length = 0;
    },
    undo: (current) => {
      const previous = past.pop();
      if (previous === undefined) return undefined;
      future.push(current);
      return previous;
    },
    redo: (current) => {
      const next = future.pop();
      if (next === undefined) return undefined;
      past.push(current);
      return next;
    },
    canUndo: () => past.length > 0,
    canRedo: () => future.length > 0,
  };
}

/** История набора поля. */
export function useTextHistory(): TextHistory {
  const history = useRef<TextHistory | null>(null);
  if (history.current === null) history.current = createTextHistory();
  return history.current;
}

/**
 * Ctrl+Z и Ctrl+Y в поле: отмена набора, а не правки документа.
 *
 * Возвращает `true`, если сочетание разобрано здесь: поле забрало его и
 * отменило набор само. `apply` получает значение, которое надо поставить в
 * поле.
 */
export function undoInField(
  event: KeyboardEvent<HTMLElement>,
  history: TextHistory,
  current: string,
  apply: (value: string) => void,
): boolean {
  const ctrl = event.ctrlKey || event.metaKey;
  if (!ctrl || event.altKey) return false;
  const code = event.code;
  const isUndo = code === 'KeyZ' && !event.shiftKey;
  const isRedo = code === 'KeyY' || (code === 'KeyZ' && event.shiftKey);
  if (!isUndo && !isRedo) return false;
  // Сочетание достаётся полю всегда: своя отмена браузера в контролируемом
  // поле всё равно молчит, а две разные отмены сбивают с толку.
  event.preventDefault();
  event.stopPropagation();
  const value = isUndo ? history.undo(current) : history.redo(current);
  if (value !== undefined) apply(value);
  return true;
}
