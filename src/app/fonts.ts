/**
 * Шрифты: три обобщённые гарнитуры и установленные в системе.
 *
 * Обобщённые (`sans`, `serif`, `mono`) остаются: их знает ядро без всякой
 * папки шрифтов, и документ, собранный на машине без Times New Roman, всё
 * равно получит похожий шрифт. Установленные называются по имени и уходят в
 * ядро строкой `Имя|bold|italic` — черта отличает их от обобщённых
 * (`textfont::TextFont::load_named`).
 *
 * Список установленного ядро собирает один раз за сеанс, и здесь он тоже
 * спрашивается один раз: панель текста открывается часто, а ответ не
 * меняется.
 */

import { useEffect, useState } from 'react';

import * as api from '../api/client';
import type { SystemFontFamily } from '../api/types';

/** Обобщённые гарнитуры — работают на любой машине. */
export const GENERIC_FONTS = [
  { id: 'sans', label: 'font.sans', css: "Arial, 'Segoe UI', sans-serif" },
  { id: 'serif', label: 'font.serif', css: "'Times New Roman', Georgia, serif" },
  { id: 'mono', label: 'font.mono', css: "Consolas, 'Cascadia Mono', monospace" },
] as const;

export type GenericFont = (typeof GENERIC_FONTS)[number]['id'];

export function isGenericFont(family: string): family is GenericFont {
  return GENERIC_FONTS.some((item) => item.id === family);
}

let cached: Promise<SystemFontFamily[]> | null = null;

/** Установленные гарнитуры с кириллицей. Пустой список — ядро недоступно. */
export function useSystemFonts(): SystemFontFamily[] {
  const [fonts, setFonts] = useState<SystemFontFamily[]>([]);
  useEffect(() => {
    let alive = true;
    cached ??= api.systemFonts().catch(() => {
      // Ошибку не запоминаем: следующий раз спросим снова.
      cached = null;
      return [];
    });
    void cached.then((list) => {
      if (alive) setFonts(list);
    });
    return () => {
      alive = false;
    };
  }, []);
  return fonts;
}

/** Имя шрифта без пробелов, дефисов и регистра: `TimesNewRomanPSMT` → `timesnewromanpsmt`. */
const squash = (name: string) => name.toLowerCase().replace(/[^a-zа-я0-9]/gi, '');

/**
 * Какой гарнитурой показать шрифт, записанный в файле.
 *
 * В файле шрифт назван по-своему — `TimesNewRomanPSMT`, `Calibri-Bold`,
 * `ArialMT`, — а в списке установленных он «Times New Roman». Ищем
 * установленную гарнитуру, чьё имя начинает имя из файла, и берём самую
 * длинную: «Arial Narrow» точнее, чем «Arial». Не нашлось — обобщённая по
 * виду: с засечками, рубленая, моноширинная.
 *
 * Одной эвристикой пользуются и рамки строк, и рамки абзацев: двух копий
 * правил выбора шрифта быть не должно.
 */
export function familyOfFont(name: string, installed: { name: string }[]): string {
  const base = squash(name);
  let best: string | null = null;
  for (const font of installed) {
    const key = squash(font.name);
    if (key.length >= 3 && base.startsWith(key) && (!best || key.length > squash(best).length)) best = font.name;
  }
  if (best) return best;
  const lower = name.toLowerCase();
  // Клоны Times и Courier из TeX и Ghostscript называются по-своему:
  // NimbusRomNo9L строка показывалась «Рубленым», и смена одного кегля
  // переписывала её Helvetica.
  if (/courier|mono|consol|nimbusmon|cousine/.test(lower)) return 'mono';
  if (/times|serif|roman|georgia|garamond|minion|cambria|nimbusrom|termes|tinos/.test(lower) && !/sans/.test(lower)) {
    return 'serif';
  }
  return 'sans';
}

/**
 * Имя шрифта для ядра.
 *
 * Обобщённая гарнитура — `serif-bold-italic`, как было всегда; установленная
 * — `Times New Roman|bold|italic`.
 */
export function fontName(family: string, bold: boolean, italic: boolean): string {
  const flags = [bold ? 'bold' : '', italic ? 'italic' : ''].filter(Boolean);
  if (isGenericFont(family)) return [family, ...flags].join('-');
  // Черта обязательна и без признаков: по ней ядро и узнаёт установленный
  // шрифт. `Arial|` — обычный Arial, `Arial` — обобщённый рубленый.
  return flags.length > 0 ? [family, ...flags].join('|') : `${family}|`;
}

/**
 * Экранная гарнитура по имени, которое ушло бы в ядро.
 *
 * Имя бывает трёх видов:
 *
 *  — обобщённая гарнитура: `sans`, `serif`, `mono` (с признаками:
 *    `serif-bold-italic`);
 *  — установленная с чертой: `Times New Roman|bold` — так её передаёт ядро;
 *  — установленная без черты: `Times New Roman` — так её называет список
 *    установленных шрифтов.
 *
 * Третий вид раньше уходил в обобщённую рубленую: рамка редактора показывала
 * текст Arial вместо шрифта документа, и при первом же щелчке по тексту тот
 * менял начертание и apparent-кегль. Теперь имя установленной гарнитуры
 * используется как есть.
 */
export function fontCss(name: string | undefined | null): string {
  const key = (name ?? 'sans').trim();
  if (key.includes('|')) {
    const family = key.split('|')[0].trim();
    return `'${family.replace(/'/g, '')}', ${fallbackCss(family)}`;
  }
  const found = GENERIC_FONTS.find((item) => key === item.id || key.startsWith(`${item.id}-`));
  if (found) return found.css;
  // Имя установленной гарнитуры — как есть: «Times New Roman» это «Times New
  // Roman», а не обобщённая рубленая.
  return `'${key.replace(/'/g, '')}', ${fallbackCss(key)}`;
}

/**
 * Запасная гарнитура для установленной, которой на машине нет.
 *
 * Класс берётся по имени: Times без Times New Roman должен остаться засечным,
 * а не стать рубленым.
 */
function fallbackCss(name: string): string {
  const lower = name.toLowerCase();
  if (/courier|mono|consol|nimbusmon|cousine/.test(lower)) {
    return "Consolas, 'Cascadia Mono', monospace";
  }
  if (
    /times|serif|roman|georgia|garamond|minion|cambria|nimbusrom|termes|tinos/.test(lower) &&
    !/sans/.test(lower)
  ) {
    return 'Georgia, serif';
  }
  return "Arial, 'Segoe UI', sans-serif";
}

/** Жирный и курсив в имени — для экранного показа заметки. */
export function fontFlags(name: string | undefined | null): { bold: boolean; italic: boolean } {
  const key = (name ?? '').toLowerCase();
  return { bold: key.includes('bold'), italic: key.includes('italic') };
}
