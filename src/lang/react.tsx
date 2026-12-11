/**
 * Провайдер языка интерфейса.
 *
 * Язык живёт в настройках, а настройки — в хранилище браузера. Здесь он
 * превращается в то, чем пользуется интерфейс: в подстановку `t` и в
 * `document.lang`.
 */

import { createContext, useContext, useEffect, useMemo, type ReactNode } from 'react';

import { useSettings } from '../app/settings';
import {
  resolveLocale,
  setLocale,
  translate,
  type LanguageSetting,
  type Locale,
  type Translate,
} from './core';

interface LangValue {
  /** Какой язык показан сейчас. */
  locale: Locale;
  /** Что выбрал человек: язык системы или конкретный. */
  language: LanguageSetting;
  /** Перевод: ключ и, если нужно, значения для подстановки. */
  t: Translate;
  /** Сменить язык интерфейса. */
  setLanguage: (value: LanguageSetting) => void;
}

const LangContext = createContext<LangValue | null>(null);

export function LangProvider({ children }: { children: ReactNode }) {
  const { language, setLanguage } = useSettings();
  const locale = resolveLocale(language);

  // Язык — в общий счётчик сразу при отрисовке, а не по эффекту: примитивы
  // интерфейса берут перевод из модуля, и они должны увидеть новый язык в
  // этом же кадре, а не следующем.
  setLocale(locale);

  // Язык — и в корне документа: от него зависят правила переноса в браузере,
  // озвучка и поиск по странице.
  useEffect(() => {
    document.documentElement.lang = locale;
  }, [locale]);

  const value = useMemo<LangValue>(
    () => ({
      locale,
      language,
      t: (key, params) => translate(locale, key, params),
      setLanguage,
    }),
    [locale, language, setLanguage],
  );

  return <LangContext.Provider value={value}>{children}</LangContext.Provider>;
}

/**
 * Перевод и текущий язык.
 *
 * `t` берётся отсюда, а не из модуля: компонент, взявший перевод из
 * контекста, перерисуется, когда человек сменит язык. Тот, кто взял его из
 * модуля, останется со старым текстом до следующего кадра.
 */
export function useLang(): LangValue {
  const value = useContext(LangContext);
  if (!value) {
    throw new Error('useLang используется вне LangProvider');
  }
  return value;
}
