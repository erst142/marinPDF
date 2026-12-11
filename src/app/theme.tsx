/**
 * Оформление окна: тёмное, светлое или как в Windows, плюс цвет акцента.
 *
 * Всё оформление живёт в переменных `index.css`. Здесь — только решение:
 * какая тема сейчас и какой акцент, и применение их к корню документа.
 *
 * Три источника правды, и они не мешают друг другу:
 *
 * * `settings.appearance.theme` — что выбрал человек: `dark`, `light` или
 *   `system`;
 * * `prefers-color-scheme` — что говорит система прямо сейчас (в WebView2
 *   это и есть тема Windows, поэтому она меняется живьём);
 * * ядро (`system_theme`) — реестр Windows: тема приложений и цвет акцента.
 *
 * Реестр нужен ради акцента: в браузере нет API, который бы его отдал.
 * Читается он один раз за настройку, а не на каждый кадр.
 *
 * Тема применяется атрибутом `data-theme` на корне документа, акцент —
 * переменной `--mp-accent`. Остальное (приглушённый акцент, его текст,
 * рамки) выводится в CSS через `color-mix`, чтобы оттенок правился в одном
 * месте, а не в сотне классов.
 */

import { createContext, useCallback, useContext, useEffect, useMemo, useState, type ReactNode } from 'react';

import * as api from '../api/client';
import { useSettings } from './settings';

/** Тема, которая применена сейчас. */
export type ResolvedTheme = 'dark' | 'light';

const DARK_QUERY = '(prefers-color-scheme: dark)';

/** Акцент Windows по умолчанию — тот же, что у Windows 11. */
export const DEFAULT_ACCENT = '#3b82f6';

interface SystemState {
  /** Тема приложений Windows; `null`, если система недоступна. */
  theme: ResolvedTheme | null;
  /** Акцент Windows в виде `#rrggbb`; `null`, если прочесть не удалось. */
  accent: string | null;
}

interface ThemeValue extends SystemState {
  /** Что выбрал человек. */
  mode: 'dark' | 'light' | 'system';
  /** Какая тема применена. */
  resolved: ResolvedTheme;
  /** Акцент Windows, как его сообщила система; `null`, если прочесть не удалось. */
  systemAccent: string | null;
  /** Акцент, который применён. */
  accent: string;
  /** Перечитать оформление системы — после того, как человек сменил его в Windows. */
  refresh: () => Promise<void>;
}

const ThemeContext = createContext<ThemeValue | null>(null);

/** Тёмный текст на светлой заливке. */
const INK = '#0b0b0d';

/** Контраст обычного текста по WCAG 2.2 AA — 4,5:1. */
const TEXT_CONTRAST = 4.5;

/**
 * Насколько можно затемнить акцент ради белого текста.
 *
 * До 16 % оттенок остаётся тем же: синий остаётся синим, оранжевый —
 * оранжевым. Дальше цвет начинает «замыливаться» — бирюзовый или жёлтый
 * после затемнения на четверть уже не прочесть как бирюзовый или жёлтый, и
 * для таких акцентов лучше тёмный текст на чистом цвете.
 */
const MAX_DARKENING = 0.16;

type Rgb = [number, number, number];

function parseHex(hex: string): Rgb | null {
  const value = hex.replace('#', '');
  if (!/^[0-9a-f]{6}$/i.test(value)) return null;
  return [parseInt(value.slice(0, 2), 16), parseInt(value.slice(2, 4), 16), parseInt(value.slice(4, 6), 16)];
}

function toHex([r, g, b]: Rgb): string {
  const channel = (value: number) =>
    Math.max(0, Math.min(255, Math.round(value)))
      .toString(16)
      .padStart(2, '0');
  return `#${channel(r)}${channel(g)}${channel(b)}`;
}

/** Относительная яркость по WCAG: каналы сначала приводятся к линейному виду. */
function luminance([r, g, b]: Rgb): number {
  const linear = (channel: number) => {
    const c = channel / 255;
    return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b);
}

/** Контраст двух цветов по WCAG: от 1 (неразличимы) до 21. */
export function contrastRatio(a: Rgb, b: Rgb): number {
  const first = luminance(a);
  const second = luminance(b);
  return (Math.max(first, second) + 0.05) / (Math.min(first, second) + 0.05);
}

function toOklab([r, g, b]: Rgb): Rgb {
  const linear = (channel: number) => {
    const c = channel / 255;
    return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  };
  const R = linear(r);
  const G = linear(g);
  const B = linear(b);
  const l = Math.cbrt(0.4122214708 * R + 0.5363325363 * G + 0.0514459929 * B);
  const m = Math.cbrt(0.2119034982 * R + 0.6806995451 * G + 0.1073969566 * B);
  const s = Math.cbrt(0.0883024619 * R + 0.2817188376 * G + 0.6299787005 * B);
  return [
    0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s,
    1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s,
    0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s,
  ];
}

function fromOklab([L, a, b]: Rgb): Rgb {
  const l = (L + 0.3963377774 * a + 0.2158037573 * b) ** 3;
  const m = (L - 0.1055613458 * a - 0.0638541728 * b) ** 3;
  const s = (L - 0.0894841775 * a - 1.291485548 * b) ** 3;
  const gamma = (value: number) => {
    const c = value <= 0.0031308 ? 12.92 * value : 1.055 * value ** (1 / 2.4) - 0.055;
    return c * 255;
  };
  return [
    gamma(4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s),
    gamma(-1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s),
    gamma(-0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s),
  ];
}

/** Смешивает цвета в OKLab — так же, как это делает `color-mix(in oklab, …)` в CSS. */
function mix(from: Rgb, to: Rgb, amount: number): Rgb {
  const a = toOklab(from);
  const b = toOklab(to);
  return fromOklab([
    a[0] + (b[0] - a[0]) * amount,
    a[1] + (b[1] - a[1]) * amount,
    a[2] + (b[2] - a[2]) * amount,
  ]);
}

/**
 * Сдвигает цвет к `toward`, пока контраст с `against` не достигнет нужного.
 *
 * Возвращает `null`, если в пределах `limit` контраста набрать не удалось.
 */
function shiftUntil(
  from: Rgb,
  toward: Rgb,
  against: Rgb,
  limit: number,
): Rgb | null {
  const step = 0.02;
  let amount = 0;
  let color = from;
  // Замеряем уже округлённый цвет: в CSS уйдёт он, а не точное значение.
  while (contrastRatio(color, against) < TEXT_CONTRAST) {
    amount += step;
    if (amount > limit + 1e-9) return null;
    color = parseHex(toHex(mix(from, toward, amount))) as Rgb;
  }
  return color;
}

/** Заливка акцентной кнопки и текст на ней. */
export interface AccentFill {
  /** Цвет текста на заливке. */
  fg: string;
  /** Заливка в покое. */
  fill: string;
  /** Заливка при наведении. */
  hover: string;
}

/**
 * Подбирает заливку и текст на ней под любой акцент.
 *
 * Акцент приходит из Windows или из настроек, и он может быть каким угодно —
 * от тёмно-бордового до жёлтого. Раньше текст выбирался по порогу яркости, и
 * на светлом акценте белый текст давал 2:1. Теперь контраст считается к
 * фактической заливке, а если его не хватает — заливка подправляется:
 *
 * * белый текст на чистом акценте, если он проходит (тёмные акценты);
 * * белый текст на слегка затемнённом акценте, если хватает 16 %;
 * * тёмный текст на чистом акценте — для светлых акцентов.
 */
export function accentFill(hex: string): AccentFill {
  const raw = parseHex(hex);
  if (!raw) return { fg: '#ffffff', fill: hex, hover: hex };

  const white: Rgb = [255, 255, 255];
  const ink = parseHex(INK) as Rgb;
  const black: Rgb = [0, 0, 0];

  if (contrastRatio(raw, white) >= TEXT_CONTRAST) {
    // Заливка в покое чуть глубже — так кнопка выглядит объёмнее.
    return { fg: '#ffffff', fill: toHex(mix(raw, black, 0.14)), hover: hex };
  }

  const darkened = shiftUntil(raw, black, white, MAX_DARKENING);
  if (darkened) {
    return { fg: '#ffffff', fill: toHex(mix(darkened, black, 0.14)), hover: toHex(darkened) };
  }

  // Акцент светлый: тёмный текст читается на нём в разы лучше белого.
  // Наведение — чуть светлее, от этого контраст с тёмным текстом только растёт.
  const base = shiftUntil(raw, white, ink, 0.6) ?? raw;
  return { fg: INK, fill: toHex(base), hover: toHex(mix(base, white, 0.12)) };
}

/** Нормализует цвет к `#rrggbb`; мусор возвращает как есть — пусть покрасит как угодно. */
export function normalizeAccent(value: string): string {
  const trimmed = value.trim();
  if (/^#[0-9a-f]{6}$/i.test(trimmed)) return trimmed.toLowerCase();
  if (/^#[0-9a-f]{3}$/i.test(trimmed)) {
    const [, r, g, b] = trimmed;
    return `#${r}${r}${g}${g}${b}${b}`.toLowerCase();
  }
  return trimmed;
}

export function ThemeProvider({ children }: { children: ReactNode }) {
  const settings = useSettings();
  const [system, setSystem] = useState<SystemState>({ theme: null, accent: null });
  const [prefersDark, setPrefersDark] = useState(
    () => typeof window !== 'undefined' && window.matchMedia(DARK_QUERY).matches,
  );

  const refresh = useCallback(async () => {
    if (!api.isDesktop()) return;
    try {
      const value = await api.systemTheme();
      setSystem({
        theme: value.theme === 'light' ? 'light' : 'dark',
        accent: value.accent ? normalizeAccent(value.accent) : null,
      });
    } catch {
      // Ядро недоступно — остаётся то, что уже знаем.
    }
  }, []);

  // Системная тема меняется живьём: человек переключил её в Windows, окно
  // должно последовать, не дожидаясь перезапуска.
  useEffect(() => {
    const media = window.matchMedia(DARK_QUERY);
    const onChange = () => setPrefersDark(media.matches);
    media.addEventListener('change', onChange);
    return () => media.removeEventListener('change', onChange);
  }, []);

  // Системное оформление читаем при запуске и возврате к окну: человек мог
  // сменить акцент в Windows, пока приложение было в фоне.
  useEffect(() => {
    void refresh();
    const onFocus = () => void refresh();
    window.addEventListener('focus', onFocus);
    return () => window.removeEventListener('focus', onFocus);
  }, [refresh]);

  const resolved: ResolvedTheme =
    settings.appearance.theme === 'system'
      ? (system.theme ?? (prefersDark ? 'dark' : 'light'))
      : settings.appearance.theme === 'light'
        ? 'light'
        : 'dark';

  const accent =
    settings.appearance.accentSource === 'windows' && system.accent
      ? system.accent
      : normalizeAccent(settings.appearance.accent) || DEFAULT_ACCENT;

  // Применение к корню документа: тема — атрибут, акцент — переменная.
  useEffect(() => {
    const root = document.documentElement;
    // На время смены темы переходы отключаем: иначе каждая кнопка перекрашивается
    // со своей скоростью, и окно «размазывается» на 180 мс. Класс снимается
    // через два кадра — когда браузер уже нарисовал новую тему.
    root.classList.add('mp-theme-switch');
    root.dataset.theme = resolved;
    const fill = accentFill(accent);
    root.style.setProperty('--mp-accent', accent);
    root.style.setProperty('--mp-accent-fg', fill.fg);
    root.style.setProperty('--mp-accent-fill', fill.fill);
    root.style.setProperty('--mp-accent-fill-hover', fill.hover);

    let second = 0;
    const first = requestAnimationFrame(() => {
      second = requestAnimationFrame(() => root.classList.remove('mp-theme-switch'));
    });
    return () => {
      cancelAnimationFrame(first);
      cancelAnimationFrame(second);
      root.classList.remove('mp-theme-switch');
    };
  }, [resolved, accent]);

  const value = useMemo<ThemeValue>(
    () => ({
      ...system,
      mode: settings.appearance.theme,
      resolved,
      systemAccent: system.accent,
      accent,
      refresh,
    }),
    [system, settings.appearance.theme, resolved, accent, refresh],
  );

  return <ThemeContext.Provider value={value}>{children}</ThemeContext.Provider>;
}

export function useTheme(): ThemeValue {
  const value = useContext(ThemeContext);
  if (!value) {
    throw new Error('useTheme используется вне ThemeProvider');
  }
  return value;
}
