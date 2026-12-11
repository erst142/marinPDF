/**
 * Поля печати: готовые наборы и человеческие подписи.
 *
 * Отдельный модуль — потому что наборы нужны и окну печати, и настройкам, а
 * живут они в разных местах приложения. Ядро про поля знает только миллиметры,
 * поэтому подсказка «узкие» → «1,27 см со всех сторон» живёт здесь ключом, а
 * сам текст — в словаре.
 */

import type { PrintMargins } from '../api/types';
import type { MessageKey } from '../lang/areas';
import { getLocale, t as translate } from '../lang/core';

/** Готовый набор полей или свои значения. */
export type MarginPreset = 'none' | 'normal' | 'narrow' | 'wide' | 'custom';

/**
 * Наборы полей — те же, что у Word для A4.
 *
 * «Обычные» — 2 см сверху и снизу, 3 см слева и 1,5 см справа: так в русском
 * Word выглядит лист A4. «Узкие» — 1,27 см со всех сторон, «широкие» — вдвое
 * больше обычных по верху и низу.
 */
export const MARGIN_PRESETS: Record<Exclude<MarginPreset, 'custom'>, PrintMargins> = {
  none: { top: 0, right: 0, bottom: 0, left: 0 },
  normal: { top: 20, right: 15, bottom: 20, left: 30 },
  narrow: { top: 12.7, right: 12.7, bottom: 12.7, left: 12.7 },
  wide: { top: 50.8, right: 31.8, bottom: 50.8, left: 31.8 },
};

/**
 * Как называется набор в списке — ключом надписи.
 *
 * Ключ, а не готовый текст: надпись переводится в момент отрисовки, а текст,
 * собранный при импорте модуля, застыл бы на том языке, который был тогда.
 */
export const MARGIN_PRESET_LABELS: Record<MarginPreset, MessageKey> = {
  none: 'settings.print.margins.option.none',
  normal: 'settings.print.margins.option.normal',
  narrow: 'settings.print.margins.option.narrow',
  wide: 'settings.print.margins.option.wide',
  custom: 'settings.print.margins.option.custom',
};

/**
 * Что значит набор — своими словами, как подсказка в списке.
 *
 * Ключ, а не готовый текст: подсказку переводит окно печати в момент
 * отрисовки, а текст, собранный при импорте, застыл бы на прежнем языке.
 */
export const MARGIN_PRESET_HINTS: Record<MarginPreset, MessageKey> = {
  none: 'app.print.margins.hint.none',
  normal: 'app.print.margins.hint.normal',
  narrow: 'app.print.margins.hint.narrow',
  wide: 'app.print.margins.hint.wide',
  custom: 'app.print.margins.hint.custom',
};

/** Поля, которые понимает ядро: набор или свои значения. */
export function marginsOf(
  preset: MarginPreset,
  custom?: PrintMargins | null,
): PrintMargins | null {
  if (preset === 'custom') {
    const value = custom ?? MARGIN_PRESETS.normal;
    return { ...value };
  }
  const margins = MARGIN_PRESETS[preset];
  // «Без полей» — печатать по всей области принтера: пустые поля ядру не
  // нужны, а четыре нуля в задании только путают.
  if (margins.top === 0 && margins.right === 0 && margins.bottom === 0 && margins.left === 0) {
    return null;
  }
  return { ...margins };
}

/**
 * Сантиметры из миллиметров — как их пишет человек: «1,27 см».
 *
 * Разделитель дробной части и единица измерения — по языку интерфейса:
 * в русском «1,27 см», в английском «1.27 cm». Единица «см» взята из словаря
 * правки (`tools.edit.unit.cm`): текст совпадает дословно, второй раз
 * заводить его не надо.
 */
export function cm(mm: number): string {
  const value = mm / 10;
  const text = Number.isInteger(value)
    ? String(value)
    : value.toFixed(2).replace(/0+$/, '').replace(/\.$/, '');
  const separator = getLocale() === 'ru' ? ',' : '.';
  return `${text.replace('.', separator)} ${translate('tools.edit.unit.cm')}`;
}

/** Поля одной строкой — как в Word: «Верх: 2 см снизу: 2 см…». */
export function marginsSummary(margins: PrintMargins | null): string {
  if (!margins) return translate('app.print.margins.hint.none');
  return translate('app.print.margins.summary', { top: cm(margins.top), bottom: cm(margins.bottom), left: cm(margins.left), right: cm(margins.right) });
}
