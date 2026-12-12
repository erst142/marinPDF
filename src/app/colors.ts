/**
 * Недавние цвета — то, что человек брал пипеткой.
 *
 * Пипетка работает с любым экраном, а пользоваться цветом надо в
 * приложении. Цвет из чужой программы некому вернуть сразу: пока человек
 * там, приложение может быть свёрнуто. Список недавних цветов — мостик
 * между этими половинами: цвет лежит рядом с палитрой и применяется одним
 * щелчком.
 *
 * Хранится рядом с настройками, но отдельно: это не предпочтение, а след
 * работы.
 */

import { useSyncExternalStore } from 'react';

/** Куда применяется взятный цвет. */
export type ColorTarget = 'ink' | 'highlight' | 'shapeStroke' | 'shapeFill';

const KEY = 'marinpdf.colors.v1';

/** Сколько цветов держим: больше восьми — уже не «недавние», а «все». */
const LIMIT = 8;

export interface RecentColorState {
  /** Цвета, самый новый первым. */
  colors: string[];
  /** Куда в последний раз применили цвет. */
  target: ColorTarget | null;
}

const EMPTY: RecentColorState = { colors: [], target: null };

const TARGETS: ColorTarget[] = ['ink', 'highlight', 'shapeStroke', 'shapeFill'];

function read(): RecentColorState {
  try {
    const raw = window.localStorage.getItem(KEY);
    const parsed = raw ? (JSON.parse(raw) as unknown) : null;
    if (!parsed || typeof parsed !== 'object') return EMPTY;
    const state = parsed as Partial<RecentColorState>;
    const colors = Array.isArray(state.colors)
      ? state.colors.filter(
          (color): color is string =>
            typeof color === 'string' && /^#[0-9a-f]{6}$/i.test(color),
        )
      : [];
    const target =
      state.target && TARGETS.includes(state.target) ? state.target : null;
    return { colors, target };
  } catch {
    return EMPTY;
  }
}

let state: RecentColorState = read();
const listeners = new Set<() => void>();

function publish(next: RecentColorState) {
  state = next;
  try {
    window.localStorage.setItem(KEY, JSON.stringify(next));
  } catch {
    // Хранилище недоступно — список просто не переживёт перезапуск.
  }
  for (const listener of listeners) listener();
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

function snapshot(): RecentColorState {
  return state;
}

/** Недавние цвета и цель последнего выбора. */
export function useRecentColors(): RecentColorState {
  return useSyncExternalStore(subscribe, snapshot, snapshot);
}

/** Запомнить взятый цвет: он встаёт первым, прежние уходят вниз. */
export function rememberColor(color: string, target?: ColorTarget): void {
  const colors = [
    color,
    ...state.colors.filter((item) => item.toLowerCase() !== color.toLowerCase()),
  ].slice(0, LIMIT);
  publish({ colors, target: target ?? state.target });
}

/** Запомнить, к какому цвету пипетка приготовилась. */
export function rememberTarget(target: ColorTarget): void {
  if (state.target === target) return;
  publish({ ...state, target });
}
