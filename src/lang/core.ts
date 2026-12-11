/**
 * Язык интерфейса: словари, подстановка и выбор языка.
 *
 * ## Как это устроено
 *
 * Надписи лежат в словарях (`src/lang/areas`), а в коде — ключи. Русский
 * словарь — источник правды: там текст, который был в интерфейсе до
 * появления второго языка.
 *
 * ## Почему своё, а не библиотека
 *
 * Готовая библиотека локализации умеет то же самое плюс интерполяцию по позициям, даты и
 * числа по локали, вложенные ключи и догрузку языков по требованию. Здесь
 * нужно только первое: два языка, подстановка по имени и переключение без
 * перезапуска. Своя реализация — это сто строк вместо пачки зависимостей и
 * лишних соглашений: ключ проверяет компилятор, словари — обычные
 * TypeScript-файлы, а значит, их правят те же редактор и линтер, что и
 * остальной код.
 *
 * ## Как выглядят ключи
 *
 * Ключ — это имя надписи, а не её текст: `shell.titleBar.open`, а не
 * «Открыть». Иначе при правке надписи пришлось бы искать её по всему коду.
 */

import { DICT_EN, DICT_RU, type MessageKey } from './areas';

/** Языки интерфейса. */
export type Locale = 'ru' | 'en';

/** Что выбрал человек: язык системы или конкретный. */
export type LanguageSetting = 'system' | Locale;

/** Перевод: ключ и, если нужно, значения для подстановки. */
export type Translate = (key: MessageKey, params?: Record<string, string | number>) => string;

/** Ключ настройки в хранилище — тот же, что у остальных настроек. */
const STORAGE_KEY = 'marinpdf.settings.v2';

/**
 * Язык системы.
 *
 * Берётся первая часть языкового тега: `en-US` — это `en`. Список языков
 * системы длинный, но интерфейс знает два, и всё остальное откатывается к
 * английскому: он и есть язык по умолчанию для всех прочих.
 */
export function detectSystemLocale(): Locale {
  const tags = [navigator.language, ...(navigator.languages ?? [])];
  for (const tag of tags) {
    const base = tag.toLowerCase().split('-')[0];
    if (base === 'ru') return 'ru';
    if (base === 'en') return 'en';
  }
  return 'en';
}

/** Какой язык показывать при выбранной настройке. */
export function resolveLocale(setting: LanguageSetting): Locale {
  return setting === 'system' ? detectSystemLocale() : setting;
}

/**
 * Подстановка.
 *
 * В словаре вместо значения стоит имя: «Страница {n} из {total}». Имя
 * подставляется значением, а не позицией: при правке текста порядок
 * подстановок не должен разъезжаться с текстом.
 */
export function translate(
  locale: Locale,
  key: MessageKey,
  params?: Record<string, string | number>,
): string {
  const dict = (locale === 'en' ? DICT_EN : DICT_RU) as Record<string, string>;
  const template = dict[key] ?? (DICT_RU as Record<string, string>)[key] ?? key;
  if (!params) return template;
  return template.replace(/\{(\w+)\}/g, (match, name: string) =>
    name in params ? String(params[name]) : match,
  );
}

/**
 * Язык для кода вне React.
 *
 * Окно прогресса живёт своей страницей и без провайдера, поэтому текущий
 * язык хранится ещё и здесь: его выставляет `LangProvider`, когда человек
 * переключает язык.
 */
let currentLocale: Locale = 'ru';

/** Какой язык сейчас в силе. */
export function getLocale(): Locale {
  return currentLocale;
}

/** Сменить язык для кода вне React. */
export function setLocale(locale: Locale): void {
  currentLocale = locale;
}

/** Перевод для кода вне React: ключ и значения для подстановки. */
export function t(key: MessageKey, params?: Record<string, string | number>): string {
  return translate(currentLocale, key, params);
}

/** Выбор языка из хранилища — до того, как проснётся React. */
export function readStoredLanguage(): LanguageSetting {
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY);
    const parsed = raw ? (JSON.parse(raw) as { language?: string }) : null;
    const value = parsed?.language;
    return value === 'ru' || value === 'en' || value === 'system' ? value : 'system';
  } catch {
    return 'system';
  }
}

/**
 * Язык для окна без React.
 *
 * Вызывается один раз при загрузке страницы: провайдера там нет, а текст
 * нужен сразу.
 */
export function initLocale(): Locale {
  const locale = resolveLocale(readStoredLanguage());
  setLocale(locale);
  return locale;
}

/** Формы слова при счёте. */
export interface CountForms {
  /** Русский: одна, две-четыре, много. */
  ru: [string, string, string];
  /** Английский: одна, много. */
  en: [string, string];
}

/**
 * Склонение существительного по числу — с учётом языка интерфейса.
 *
 * В русском форм три (1 страница, 2 страницы, 5 страниц), в английском
 * двух (1 page, 2 pages). Английская форма «много» совпадает с русской
 * «много» по смыслу, но не по числу — поэтому формы разведены.
 */
export function pluralize(count: number, forms: CountForms, locale: Locale = currentLocale): string {
  if (locale === 'en') return `${count} ${count === 1 ? forms.en[0] : forms.en[1]}`;
  const abs = Math.abs(count) % 100;
  const last = abs % 10;
  if (abs > 10 && abs < 20) return `${count} ${forms.ru[2]}`;
  if (last > 1 && last < 5) return `${count} ${forms.ru[1]}`;
  if (last === 1) return `${count} ${forms.ru[0]}`;
  return `${count} ${forms.ru[2]}`;
}
