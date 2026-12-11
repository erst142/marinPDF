/**
 * Сборка словарей.
 *
 * Каждая область интерфейса лежит в своём файле: так надписи разных панелей
 * не сталкиваются в одном словаре на полторы тысячи строк, а разные люди
 * могут переводить разные области, не мешая друг другу.
 *
 * ## Проверка при сборке
 *
 * Ключи в русском и английском словарях обязаны совпадать. Проверяет это
 * тип: `EN_MUST_COVER` требует, чтобы в английском были все ключи русского,
 * а `EN_MUST_NOT_EXTRA` — чтобы не было лишних. Обе проверки — ошибки
 * компиляции, а не замечания на ревью.
 */

import { en as appEn, ru as appRu } from './app';
import { en as commonEn, ru as commonRu } from './common';
import { en as shellEn, ru as shellRu } from './shell';
import { en as catalogEn, ru as catalogRu } from './catalog';
import { en as viewerEn, ru as viewerRu } from './viewer';
import { en as editorEn, ru as editorRu } from './editor';
import { en as dialogsEn, ru as dialogsRu } from './dialogs';
import { en as toolsEn, ru as toolsRu } from './tools';
import { en as settingsEn, ru as settingsRu } from './settings';

/** Русский словарь — источник правды. */
export const DICT_RU = {
  ...appRu,
  ...commonRu,
  ...shellRu,
  ...catalogRu,
  ...viewerRu,
  ...editorRu,
  ...dialogsRu,
  ...toolsRu,
  ...settingsRu,
};

/** Английский словарь: те же ключи, другой текст. */
export const DICT_EN = {
  ...appEn,
  ...commonEn,
  ...shellEn,
  ...catalogEn,
  ...viewerEn,
  ...editorEn,
  ...dialogsEn,
  ...toolsEn,
  ...settingsEn,
};

/** Ключ сообщения — по нему ищется надпись. */
export type MessageKey = keyof typeof DICT_RU;

// Лишний ключ в английском словаре — ошибка компиляции.
type EnglishExtra = Exclude<keyof typeof DICT_EN, MessageKey>;
const EN_MUST_NOT_EXTRA: Record<EnglishExtra, never> = {};

// Недостающий ключ в английском словаре — тоже ошибка компиляции.
const EN_MUST_COVER: Record<MessageKey, string> = DICT_EN;

export { EN_MUST_COVER, EN_MUST_NOT_EXTRA };
