/**
 * Языки перевода — один список на все места, где их выбирают: панель
 * перевода документа, всплывающее окно и меню по правой кнопке.
 *
 * Три копии списка однажды разошлись бы: в меню появился бы казахский, а
 * панель о нём бы не знала.
 *
 * Список не обещает, что язык переведёт любая служба. Локальным моделям
 * доступны только скачанные пары, облачным — их собственный набор; честнее
 * получить от службы отказ с объяснением, чем прятать язык заранее по
 * догадке.
 *
 * Название языка — ключ надписи: в русском интерфейсе «Русский», в
 * английском «Russian». Язык перевода и язык интерфейса — разные вещи, и
 * путать их нельзя.
 */

import type { MessageKey } from '../lang/areas';

export interface Language {
  code: string;
  /** Название языка — ключ надписи. */
  label: MessageKey;
}

/** Самые частые — первыми: их и ищут в меню. */
export const LANGUAGES: Language[] = [
  { code: 'ru', label: 'lang.ru' },
  { code: 'en', label: 'lang.en' },
  { code: 'de', label: 'lang.de' },
  { code: 'fr', label: 'lang.fr' },
  { code: 'es', label: 'lang.es' },
  { code: 'it', label: 'lang.it' },
  { code: 'pt', label: 'lang.pt' },
  { code: 'zh', label: 'lang.zh' },
  { code: 'ja', label: 'lang.ja' },
  { code: 'ko', label: 'lang.ko' },
  { code: 'uk', label: 'lang.uk' },
  { code: 'be', label: 'lang.be' },
  { code: 'kk', label: 'lang.kk' },
  { code: 'pl', label: 'lang.pl' },
  { code: 'cs', label: 'lang.cs' },
  { code: 'tr', label: 'lang.tr' },
  { code: 'ar', label: 'lang.ar' },
];

/** Язык оригинала: к списку добавляется «определить само». */
export const SOURCE_LANGUAGES: Language[] = [{ code: 'auto', label: 'lang.detect' }, ...LANGUAGES];

/** Ключ названия языка; незнакомый код показывается как есть. */
export function languageLabel(code: string | undefined | null): MessageKey | string {
  if (!code) return '—';
  return SOURCE_LANGUAGES.find((item) => item.code === code)?.label ?? code;
}
