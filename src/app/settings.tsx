/**
 * Настройки приложения.
 *
 * Лежат в `localStorage`, а не в ядре. Причина простая: это предпочтения
 * интерфейса, а не состояние документа, и класть их в реестр или в файл рядом
 * с программой значило бы заводить целую подсистему настроек ради двух полей.
 *
 * **Ключей облачных служб здесь больше нет.** Раньше они лежали в
 * `localStorage` открытым текстом — то есть в файле профиля WebView2, который
 * копируется вместе с папкой пользователя. Теперь ключ хранит ядро в реестре
 * моделей, зашифрованным средствами Windows, и наружу отдаёт только признак
 * «ключ задан». Оставшийся с прежних версий ключ переезжает туда сам, при
 * первом запуске, и из настроек стирается.
 *
 * ## Как разложено
 *
 * Настройки собраны в группы: `appearance` (оформление), `viewer` (просмотр),
 * `files` (файлы и сохранение), `print` (печать), `scan` (сканирование и
 * фильтр кадра). Каждая группа — отдельный раздел панели настроек.
 *
 * Плоский список полей разрастался: тема, акцент, пороги фильтра, движок
 * перевода, подпись рецензента — всем им было тесно в одной куче, и человек
 * не находил нужное, не зная, где искать. Группы дают панели оглавление, а
 * панели — «настройки по темам», как в любом большом редакторе.
 *
 * ## Переезд со старого формата
 *
 * Прежние версии держали настройки плоско, в ключе `marinpdf.settings.v1`.
 * Теперь формат вложенный, ключ — `marinpdf.settings.v2`. Старый снимок
 * разбирается при первом запуске: значимое переносится, незнакомое отбрасывается.
 */

import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useState,
  type ReactNode,
} from 'react';

import * as api from '../api/client';
import type {
  AiSettings,
  DetectMode,
  OfficeEngineId,
  PrintDuplex,
  PrintOrientation,
  PrintScale,
  ScanColourMode,
  ScanFilter,
  ScanPaper,
  ScanPaperSource,
  TranslationConfig,
} from '../api/types';

import type { LanguageSetting } from '../lang/core';
import type { MarginPreset } from './print';

export interface AppSettings {
  /** Как выглядит окно. */
  appearance: AppearanceSettings;
  /**
   * Язык интерфейса: как в системе или конкретный.
   *
   * Язык — не оформление, а то, на котором человек читает подписи, поэтому
   * он стоит рядом с темой, а не внутри её группы.
   */
  language: LanguageSetting;
  /** Как показываются документы. */
  viewer: ViewerSettings;
  /** Файлы, сохранение, резервные копии. */
  files: FileSettings;
  /** Как печатает по умолчанию. */
  print: PrintSettings;
  /** Сканирование и обработка кадра. */
  scan: ScanSettings;
  /** Предпочитаемый конвертер офисных документов. */
  officeEngine: OfficeEngineId;
  /** Настройки переводчика: служба, направление, ключ. */
  translation: TranslationConfig;
  /**
   * Настройки ИИ: мастер-выключатель и место счёта.
   *
   * Живут в ядре (см. `api.aiSettings`), а здесь — их копия для первого
   * кадра: пока ядро не ответило, переключатель уже должен быть виден.
   */
  ai: AiSettings;
  /**
   * Подпись под примечаниями рецензирования — как «Имя пользователя» в
   * Word. Пустая — возьмётся имя учётной записи Windows.
   */
  reviewAuthor: string;
}

/** Оформление окна. */
export interface AppearanceSettings {
  /** Тёмное, светлое или как в Windows. */
  theme: ThemeMode;
  /** Откуда берётся цвет акцента: из Windows или свой. */
  accentSource: AccentSource;
  /** Свой цвет акцента — `#rrggbb`. */
  accent: string;
  /**
   * Масштаб интерфейса: 0.9 — 1.25.
   *
   * Применяется к окну целиком, как масштаб страницы в браузере: на слабом
   * экране мелкие подписи не читаются, а на большом мониторе всё можно
   * показать крупнее. Число — доля от обычного размера.
   */
  uiScale: number;
}

/** Просмотр документов. */
export interface ViewerSettings {
  /** Как показывать страницу при открытии: по ширине, по странице, как есть. */
  defaultFit: 'width' | 'page' | 'none';
  /** Как раскладывать листы: непрерывно, по одному, два рядом. */
  defaultLayout: 'continuous' | 'single' | 'spread';
  /** Показывать панель эскизов при запуске. */
  sidebarOnStart: boolean;
  /**
   * Зум строго по ширине колонки.
   *
   * На двухколоночных статьях (гайдлайны, журнальные статьи) «по ширине
   * страницы» даёт мелкий текст, а при ручном зуме приходится двигать
   * горизонтальную прокрутку. Когда включено, кнопка в строке состояния и
   * двойной щелчок по полю страницы подгоняют масштаб под колонку.
   *
   * Это функция режима научных статей: работает вместе с включённым режимом.
   */
  columnZoom: boolean;
  /**
   * Режим научных статей: общий переключатель режима.
   *
   * Включает всё сразу: превью целей, подсказки сокращений и зум по колонке.
   * Пока режим выключен, ни одна его функция не работает, а тумблеры
   * отдельных функций в настройках неактивны.
   */
  crossrefPreview: boolean;
  /**
   * Функция режима: превью целей.
   *
   * В научных статьях текст ссылается на таблицы, рисунки и список
   * литературы («Table 4», «рис. 1», «[128]»), а цели живут на других
   * страницах. Когда включено, Ctrl и щелчок по упоминанию показывают
   * фрагмент целевой страницы, не уводя с текущего места.
   */
  targetsPreview: boolean;
  /**
   * Функция режима: подсказки сокращений.
   *
   * Сокращения в тексте подсвечиваются, а по наведению показывается их
   * расшифровка. Расшифровки берутся из самого документа, а если их там нет —
   * из справочника Минздрава.
   */
  abbrevHints: boolean;
  /**
   * Подсказки при наведении: пояснения кнопок, вкладок и полей верхней панели
   * и чипа активного режима. Выключены — остаются подписи кнопок, название
   * режима и его настройки.
   */
  hints: boolean;
  /**
   * Открывать заново те документы, что были открыты при прошлом запуске.
   *
   * Восстанавливаются только те, что лежат на диске: черновики и сканы из
   * временной папки после перезапуска не восстанавливаются.
   */
  restoreSession: boolean;
}

/** Файлы и сохранение. */
export interface FileSettings {
  /**
   * Копия прежней версии файла перед перезаписью.
   *
   * Рядом с документом появляется `имя.bak.pdf` — та версия, что лежала в
   * файле до последнего сохранения. Спасение от «сохранил не туда».
   */
  backupOnSave: boolean;
  /**
   * Папка, куда предлагают сохранять результаты.
   *
   * Пусто — папка не задана, и приложение помнит ту, что выбрали в
   * диалоге в прошлый раз (как и раньше).
   */
  saveDir: string;
}

/** Печать по умолчанию. */
export interface PrintSettings {
  /** Имя принтера из списка системы. Пусто — принтер по умолчанию Windows. */
  printer: string;
  /** Копий. */
  copies: number;
  /** Ориентация листа. */
  orientation: PrintOrientation;
  /** Вписать в лист или печатать в натуральную величину. */
  scale: PrintScale;
  /** Печатать оттенками серого. */
  grayscale: boolean;
  /** Двусторонняя печать. */
  duplex: PrintDuplex;
  /** Страниц на листе. */
  pagesPerSheet: number;
  /** Поля листа: готовый набор или свои значения. */
  margins: MarginPreset;
  /** Свои поля в миллиметрах — для `margins: 'custom'`. */
  marginTop: number;
  marginRight: number;
  marginBottom: number;
  marginLeft: number;
  /** Масштаб в процентах; ноль — как `scale`. */
  scalePercent: number;
  /**
   * Прогревать принтер при запуске приложения.
   *
   * Соединение с сетевым принтером поднимается десятки секунд, и без
   * прогрева эти секунды достаются человеку: он нажал «Печать» и ждёт.
   * Прогрев поднимает соединение заранее — пока человек читает документ.
   *
   * Выключено по умолчанию: принтер при этом выходит из сна, а печатают
   * далеко не всегда.
   */
  warmUpOnStart: boolean;
}

/** Сканирование и обработка кадра. */
export interface ScanSettings {
  /** Разрешение в dpi. */
  dpi: number;
  /** Цветность кадра. */
  colour: ScanColourMode;
  /** Откуда берутся листы: с планшета, из подающего устройства, с двух сторон. */
  source: ScanPaperSource;
  /** Листов за один проход; 0 — сколько есть. */
  pages: number;
  /** Шаблон имени файла: `Скан_{дата}`. */
  nameTemplate: string;
  /** Искать границы листа на кадре. */
  autoDetect: boolean;
  /** Чем искать границы. */
  detectMode: DetectMode;
  /** Поворачивать лист, если текст лежит боком. */
  autoRotate: boolean;
  /** Фильтр, применяемый к кадру по умолчанию. */
  filter: ScanFilter;
  /** Формат бумаги в собранном документе. */
  paper: ScanPaper;
  /** Куда вставлять отсканированное в открытый документ. */
  insertAt: ScanInsertPosition;
  /** Сила бинаризации: меньше — жирнее буквы, больше — тоньше и чище фон. */
  binarizationStrength: number;
  /** Число цветов в палитре режима «Цветной документ». */
  paletteSize: number;
  /** Порог по яркости: насколько пиксель должен отличаться от бумаги. */
  valueThreshold: number;
  /** Порог по насыщенности — он и спасает цветные печати. */
  saturationThreshold: number;
  /** Выравнивать освещение: убрать тень от руки и перепад света. */
  illumination: boolean;
  /** Выпрямлять изогнутый лист: согнутый пополам снимок идёт дугой. */
  dewarp: boolean;
}

/** Куда вставлять отсканированное в открытый документ. */
export type ScanInsertPosition = 'end' | 'start' | 'after-current';

/** Как выглядит окно. */
export type ThemeMode = 'dark' | 'light' | 'system';

/** Откуда взят цвет акцента. */
export type AccentSource = 'windows' | 'custom';

const DEFAULTS: AppSettings = {
  language: 'system',
  appearance: {
    theme: 'system',
    accentSource: 'windows',
    accent: '#3b82f6',
    uiScale: 1,
  },
  viewer: {
    defaultFit: 'width',
    defaultLayout: 'continuous',
    sidebarOnStart: true,
    columnZoom: true,
    // Режим научных статей ещё дорабатывается, поэтому по умолчанию
    // выключен: включать его пока нечем.
    crossrefPreview: false,
    // Функции режима включаются вместе с ним; по умолчанию они «на месте»,
    // чтобы включение режима не требовало ещё щелчков.
    targetsPreview: true,
    abbrevHints: true,
    hints: true,
    restoreSession: false,
  },
  files: {
    backupOnSave: false,
    saveDir: '',
  },
  print: {
    printer: '',
    copies: 1,
    orientation: 'auto',
    scale: 'fit',
    grayscale: false,
    duplex: 'simplex',
    pagesPerSheet: 1,
    margins: 'none',
    marginTop: 20,
    marginRight: 15,
    marginBottom: 20,
    marginLeft: 30,
    scalePercent: 0,
    // Прогрев при запуске выключен: принтер выходит из сна при каждом
    // запуске, а печатают далеко не всегда. Включается по желанию.
    warmUpOnStart: false,
  },
  scan: {
    dpi: 300,
    colour: 'colour',
    source: 'flatbed',
    pages: 0,
    nameTemplate: 'Скан_{дата}',
    autoDetect: true,
    detectMode: 'auto',
    autoRotate: false,
    filter: 'auto',
    illumination: true,
    dewarp: true,
    paper: 'auto',
    insertAt: 'end',
    binarizationStrength: 0.2,
    paletteSize: 8,
    valueThreshold: 0.25,
    saturationThreshold: 0.2,
  },
  officeEngine: 'auto',
  ai: {
    // Нейросети помогают, как получится. Запрещать их — дело человека, а
    // не умолчание: в «Авто» приложение ведёт себя как обычно.
    usage: 'auto',
    // Крупные модели перевода — на видеокарте, мелкие — на процессоре.
    executionProvider: 'auto',
  },
  translation: {
    provider: 'local',
    source: 'auto',
    target: 'ru',
    apiKey: null,
    model: null,
    endpoint: null,
  },
  reviewAuthor: '',
};

/** Ключ прежней версии: настройки лежали плоско. */
const LEGACY_KEY = 'marinpdf.settings.v1';
const STORAGE_KEY = 'marinpdf.settings.v2';

// ---------------------------------------------------------------------------
// Разбор сохранённого
// ---------------------------------------------------------------------------

/**
 * Значение из перечисления — с проверкой.
 *
 * В `localStorage` может лежать что угодно: и руками правленное, и от другой
 * версии программы. Незнакомое значение молча заменяем умолчанием, а не
 * оставляем: иначе поле «Тема» окажется в состоянии, которого нет.
 */
function pick<T extends string>(value: unknown, allowed: readonly T[], fallback: T): T {
  return typeof value === 'string' && (allowed as readonly string[]).includes(value)
    ? (value as T)
    : fallback;
}

function pickNumber(value: unknown, fallback: number, min: number, max: number): number {
  const number = typeof value === 'number' ? value : Number(value);
  if (!Number.isFinite(number)) return fallback;
  return Math.min(Math.max(number, min), max);
}

function pickBool(value: unknown, fallback: boolean): boolean {
  return typeof value === 'boolean' ? value : fallback;
}

function pickString(value: unknown, fallback: string): string {
  return typeof value === 'string' ? value : fallback;
}

/** Слияние сохранённого с умолчаниями: после обновления программы в объекте
 * может не оказаться новых полей, и чужие лишние поля — тоже. */
function normalize(raw: unknown): AppSettings {
  const value = (raw ?? {}) as Record<string, any>;
  const appearance = (value.appearance ?? {}) as Record<string, any>;
  const viewer = (value.viewer ?? {}) as Record<string, any>;
  const files = (value.files ?? {}) as Record<string, any>;
  const print = (value.print ?? {}) as Record<string, any>;
  const scan = (value.scan ?? {}) as Record<string, any>;

  return {
    language: pick(value.language, ['system', 'ru', 'en'] as const, DEFAULTS.language),
    appearance: {
      theme: pick(appearance.theme, ['dark', 'light', 'system'] as const, DEFAULTS.appearance.theme),
      accentSource: pick(
        appearance.accentSource,
        ['windows', 'custom'] as const,
        DEFAULTS.appearance.accentSource,
      ),
      accent: pickString(appearance.accent, DEFAULTS.appearance.accent),
      uiScale: pickNumber(appearance.uiScale, DEFAULTS.appearance.uiScale, 0.8, 1.5),
    },
    viewer: {
      defaultFit: pick(
        viewer.defaultFit,
        ['width', 'page', 'none'] as const,
        DEFAULTS.viewer.defaultFit,
      ),
      defaultLayout: pick(
        viewer.defaultLayout,
        ['continuous', 'single', 'spread'] as const,
        DEFAULTS.viewer.defaultLayout,
      ),
      sidebarOnStart: pickBool(viewer.sidebarOnStart, DEFAULTS.viewer.sidebarOnStart),
      columnZoom: pickBool(viewer.columnZoom, DEFAULTS.viewer.columnZoom),
      crossrefPreview: pickBool(viewer.crossrefPreview, DEFAULTS.viewer.crossrefPreview),
      targetsPreview: pickBool(viewer.targetsPreview, DEFAULTS.viewer.targetsPreview),
      abbrevHints: pickBool(viewer.abbrevHints, DEFAULTS.viewer.abbrevHints),
      hints: pickBool(viewer.hints, DEFAULTS.viewer.hints),
      restoreSession: pickBool(viewer.restoreSession, DEFAULTS.viewer.restoreSession),
    },
    files: {
      backupOnSave: pickBool(files.backupOnSave, DEFAULTS.files.backupOnSave),
      saveDir: pickString(files.saveDir, DEFAULTS.files.saveDir),
    },
    print: {
      printer: pickString(print.printer, DEFAULTS.print.printer),
      copies: Math.round(pickNumber(print.copies, DEFAULTS.print.copies, 1, 99)),
      orientation: pick(
        print.orientation,
        ['auto', 'portrait', 'landscape'] as const,
        DEFAULTS.print.orientation,
      ),
      scale: pick(print.scale, ['fit', 'actual'] as const, DEFAULTS.print.scale),
      grayscale: pickBool(print.grayscale, DEFAULTS.print.grayscale),
      duplex: pick(
        print.duplex,
        ['simplex', 'long-edge', 'short-edge'] as const,
        DEFAULTS.print.duplex,
      ),
      pagesPerSheet: Math.round(
        pickNumber(print.pagesPerSheet, DEFAULTS.print.pagesPerSheet, 1, 16),
      ),
      margins: pick(
        print.margins,
        ['none', 'normal', 'narrow', 'wide', 'custom'] as const,
        DEFAULTS.print.margins,
      ),
      marginTop: Math.round(pickNumber(print.marginTop, DEFAULTS.print.marginTop, 0, 100)),
      marginRight: Math.round(
        pickNumber(print.marginRight, DEFAULTS.print.marginRight, 0, 100),
      ),
      marginBottom: Math.round(
        pickNumber(print.marginBottom, DEFAULTS.print.marginBottom, 0, 100),
      ),
      marginLeft: Math.round(pickNumber(print.marginLeft, DEFAULTS.print.marginLeft, 0, 100)),
      scalePercent: Math.round(pickNumber(print.scalePercent, DEFAULTS.print.scalePercent, 0, 400)),
      warmUpOnStart: pickBool(print.warmUpOnStart, DEFAULTS.print.warmUpOnStart),
    },
    scan: {
      dpi: Math.round(pickNumber(scan.dpi, DEFAULTS.scan.dpi, 75, 2400)),
      colour: pick(
        scan.colour,
        ['colour', 'grayscale', 'black-and-white'] as const,
        DEFAULTS.scan.colour,
      ),
      source: pick(
        scan.source,
        ['flatbed', 'feeder', 'duplex'] as const,
        DEFAULTS.scan.source,
      ),
      pages: Math.round(pickNumber(scan.pages, DEFAULTS.scan.pages, 0, 9999)),
      nameTemplate: pickString(scan.nameTemplate, DEFAULTS.scan.nameTemplate),
      autoDetect: pickBool(scan.autoDetect, DEFAULTS.scan.autoDetect),
      detectMode: pick(
        scan.detectMode,
        ['auto', 'basic-only', 'ai-only'] as const,
        DEFAULTS.scan.detectMode,
      ),
      autoRotate: pickBool(scan.autoRotate, DEFAULTS.scan.autoRotate),
      filter: pick(
        scan.filter,
        ['auto', 'original', 'magic-color', 'black-and-white', 'grayscale'] as const,
        DEFAULTS.scan.filter,
      ),
      illumination: pickBool(scan.illumination, DEFAULTS.scan.illumination),
      dewarp: pickBool(scan.dewarp, DEFAULTS.scan.dewarp),
      paper: pick(
        scan.paper,
        ['auto', 'a3', 'a4', 'a5', 'letter', 'legal'] as const,
        DEFAULTS.scan.paper,
      ),
      insertAt: pick(
        scan.insertAt,
        ['end', 'start', 'after-current'] as const,
        DEFAULTS.scan.insertAt,
      ),
      binarizationStrength: pickNumber(
        scan.binarizationStrength,
        DEFAULTS.scan.binarizationStrength,
        0,
        1,
      ),
      paletteSize: Math.round(pickNumber(scan.paletteSize, DEFAULTS.scan.paletteSize, 2, 64)),
      valueThreshold: pickNumber(scan.valueThreshold, DEFAULTS.scan.valueThreshold, 0, 1),
      saturationThreshold: pickNumber(
        scan.saturationThreshold,
        DEFAULTS.scan.saturationThreshold,
        0,
        1,
      ),
    },
    officeEngine: pick(
      value.officeEngine,
      ['auto', 'ms-office', 'r7-office', 'my-office', 'libreoffice', 'wps'] as const,
      DEFAULTS.officeEngine,
    ),
    translation: { ...DEFAULTS.translation, ...(value.translation ?? {}) },
    ai: {
      usage: pick(
        value.ai?.usage,
        ['auto', 'never'] as const,
        DEFAULTS.ai.usage,
      ),
      executionProvider: pick(
        value.ai?.executionProvider,
        ['auto', 'cpu', 'direct-ml'] as const,
        DEFAULTS.ai.executionProvider,
      ),
    },
    reviewAuthor: pickString(value.reviewAuthor, DEFAULTS.reviewAuthor),
  };
}

/**
 * Переезд со старого плоского формата.
 *
 * Старые версии держали всё в одном объекте: `theme`, `accent`, `hints`,
 * `scan` и прочее. Переносим поле в поле — с теми же именами, кроме тех,
 * что поменяли имя при переезде в группы.
 */
function fromLegacy(raw: unknown): AppSettings {
  const value = (raw ?? {}) as Record<string, any>;
  const legacyScan = (value.scan ?? {}) as Record<string, any>;
  return normalize({
    appearance: {
      theme: value.theme,
      accentSource: value.accentSource,
      accent: value.accent,
    },
    viewer: {
      columnZoom: value.columnZoom,
      crossrefPreview: value.crossrefPreview,
      hints: value.hints,
    },
    scan: legacyScan,
    officeEngine: value.officeEngine,
    translation: value.translation,
    reviewAuthor: value.reviewAuthor,
  });
}

function load(): AppSettings {
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY);
    if (raw) return normalize(JSON.parse(raw));

    // Нового формата ещё нет — берём прежний, если он есть.
    const legacy = window.localStorage.getItem(LEGACY_KEY);
    if (legacy) {
      const migrated = fromLegacy(JSON.parse(legacy));
      try {
        window.localStorage.setItem(STORAGE_KEY, JSON.stringify(migrated));
        window.localStorage.removeItem(LEGACY_KEY);
      } catch {
        // Приватный режим: настройки просто не переживут перезапуск.
      }
      return migrated;
    }
  } catch {
    // Битый JSON или запрет на хранилище — начинаем с умолчаний.
  }
  return normalize(DEFAULTS);
}

interface SettingsValue extends AppSettings {
  setAppearance: (patch: Partial<AppearanceSettings>) => void;
  /** Сменить язык интерфейса. */
  setLanguage: (language: LanguageSetting) => void;
  setViewer: (patch: Partial<ViewerSettings>) => void;
  setFiles: (patch: Partial<FileSettings>) => void;
  setPrint: (patch: Partial<PrintSettings>) => void;
  setScan: (patch: Partial<ScanSettings>) => void;
  setOfficeEngine: (engine: OfficeEngineId) => void;
  setTranslation: (patch: Partial<TranslationConfig>) => void;
  /** Настройки ИИ: мастер-выключатель и место счёта. */
  setAi: (patch: Partial<AiSettings>) => void;
  setReviewAuthor: (name: string) => void;
  /** Вернуть умолчания. Подпись рецензиента сохраняется: это не вид. */
  reset: () => void;
}

const SettingsContext = createContext<SettingsValue | null>(null);

export function SettingsProvider({ children }: { children: ReactNode }) {
  const [settings, setSettings] = useState<AppSettings>(load);

  // Переезд ключа из прежних версий. Один раз: отдаём ядру и стираем у себя.
  // Если ядро недоступно (браузер вместо приложения), ключ остаётся на месте
  // — потерять его молча хуже, чем подержать ещё один запуск.
  useEffect(() => {
    const key = settings.translation.apiKey?.trim();
    const provider = settings.translation.provider;
    if (!key || !provider || provider === 'local' || provider === 'custom') return;
    api
      .aiSaveProviderKey(provider, key, 'translate')
      .then(() =>
        setSettings((current) => ({
          ...current,
          translation: { ...current.translation, apiKey: null },
        })),
      )
      .catch(() => undefined);
  }, [settings.translation.apiKey, settings.translation.provider]);

  // Встроенные облачные переводчики стали обычными службами: ядро переносит
  // их ключи в записи с постоянным именем `endpoint/legacy-<служба>`. Здесь
  // остаётся перевести на ту же запись и сам выбор — ждать ядра для этого
  // незачем, имя известно заранее. Идёт после переезда ключа: тот читает
  // провайдера из того же снимка настроек.
  useEffect(() => {
    const provider = settings.translation.provider;
    if (!provider || provider === 'local' || provider === 'custom') return;
    if (settings.translation.apiKey?.trim()) return;
    setSettings((current) => ({
      ...current,
      translation: {
        ...current.translation,
        provider: 'custom',
        endpointId: `endpoint/legacy-${provider}`,
      },
    }));
  }, [settings.translation.provider, settings.translation.apiKey]);

  useEffect(() => {
    try {
      window.localStorage.setItem(STORAGE_KEY, JSON.stringify(settings));
    } catch {
      // Приватный режим или переполненное хранилище — настройки просто не
      // переживут перезапуск. Ронять из-за этого приложение незачем.
    }
  }, [settings]);

  // Масштаб интерфейса — на всё окно. `zoom` вместо `transform`: он
  // пересчитывает вёрстку, а трансформация оставила бы пустое поле справа.
  useEffect(() => {
    const root = document.documentElement;
    root.style.setProperty('zoom', String(settings.appearance.uiScale));
    return () => {
      root.style.removeProperty('zoom');
    };
  }, [settings.appearance.uiScale]);

  // Папка для сохранения живёт в общем месте с памятью о последней выбранной:
  // диалоги сохранения читают её оттуда, и результаты всех инструментов
  // складываются в одно место.
  useEffect(() => {
    api.setPreferredOutputDir(settings.files.saveDir);
  }, [settings.files.saveDir]);

  const setAppearance = useCallback((patch: Partial<AppearanceSettings>) => {
    setSettings((current) => ({ ...current, appearance: { ...current.appearance, ...patch } }));
  }, []);

  const setLanguage = useCallback((language: LanguageSetting) => {
    setSettings((current) => ({ ...current, language }));
  }, []);

  const setViewer = useCallback((patch: Partial<ViewerSettings>) => {
    setSettings((current) => ({ ...current, viewer: { ...current.viewer, ...patch } }));
  }, []);

  const setFiles = useCallback((patch: Partial<FileSettings>) => {
    setSettings((current) => ({ ...current, files: { ...current.files, ...patch } }));
  }, []);

  const setPrint = useCallback((patch: Partial<PrintSettings>) => {
    setSettings((current) => ({ ...current, print: { ...current.print, ...patch } }));
  }, []);

  const setScan = useCallback((patch: Partial<ScanSettings>) => {
    setSettings((current) => ({ ...current, scan: { ...current.scan, ...patch } }));
  }, []);

  const setOfficeEngine = useCallback((officeEngine: OfficeEngineId) => {
    setSettings((current) => ({ ...current, officeEngine }));
  }, []);

  const setTranslation = useCallback((patch: Partial<TranslationConfig>) => {
    setSettings((current) => ({
      ...current,
      translation: { ...current.translation, ...patch },
    }));
  }, []);

  // Настройки ИИ живут в ядре: там их читает всё, что считает на нейросетях.
  // Здесь — только отражение, и источник правды — ядро, поэтому при старте
  // спрашиваем его и выравниваем своё состояние по ответу.
  useEffect(() => {
    let cancelled = false;
    api
      .aiSettings()
      .then((saved) => {
        if (!cancelled) {
          setSettings((current) => ({ ...current, ai: saved }));
        }
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
    };
  }, []);

  const setAi = useCallback(
    (patch: Partial<AiSettings>) => {
      const next = { ...settings.ai, ...patch };
      setSettings((current) => ({ ...current, ai: next }));
      // Записываем в ядро же: переключатель должен действовать и без окна
      // настроек — перевод и распознавание читают его оттуда.
      api.aiSetSettings(next).catch(() => undefined);
    },
    [settings.ai],
  );

  const setReviewAuthor = useCallback((reviewAuthor: string) => {
    setSettings((current) => ({ ...current, reviewAuthor }));
  }, []);

  // Сброс не трогает подпись рецензирования: это не вид, а имя человека.
  const reset = useCallback(
    () =>
      setSettings((current) => ({
        ...normalize(DEFAULTS),
        reviewAuthor: current.reviewAuthor,
      })),
    [],
  );

  const value = useMemo<SettingsValue>(
    () => ({
      ...settings,
      setLanguage,
      setAppearance,
      setViewer,
      setFiles,
      setPrint,
      setScan,
      setOfficeEngine,
      setTranslation,
      setAi,
      setReviewAuthor,
      reset,
    }),
    [
      settings,
      setLanguage,
      setAppearance,
      setViewer,
      setFiles,
      setPrint,
      setScan,
      setOfficeEngine,
      setTranslation,
      setAi,
      setReviewAuthor,
      reset,
    ],
  );

  return <SettingsContext.Provider value={value}>{children}</SettingsContext.Provider>;
}

export function useSettings(): SettingsValue {
  const value = useContext(SettingsContext);
  if (!value) {
    throw new Error('useSettings используется вне SettingsProvider');
  }
  return value;
}

/**
 * Включены ли подсказки при наведении.
 *
 * В отличие от `useSettings` не падает вне провайдера: подсказка — примитив,
 * который рисуется и там, где настроек ещё нет (экран восстановления стоит
 * выше провайдера). Там подсказки просто не всплывают.
 */
export function useHints(): boolean {
  return useContext(SettingsContext)?.viewer.hints ?? true;
}
