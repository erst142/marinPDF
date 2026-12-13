/**
 * Состояние приложения: открытые документы, активная вкладка, уведомления.
 *
 * Хранилище намеренно простое — `useReducer` поверх контекста вместо внешней
 * библиотеки. Состояний здесь немного, они плоские, а действия наперечёт;
 * Redux или Zustand добавили бы слой абстракции, не решив ни одной проблемы.
 */

import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useReducer,
  useRef,
  useState,
  type Dispatch,
  type ReactNode,
} from 'react';

import * as api from '../api/client';
import { invalidatePages } from '../api/revision';
import { CoreFailure } from '../api/client';
import type {
  BookExternalResource,
  CoreError,
  DocumentInfo,
  SourceRef,
  TextLayerReport,
} from '../api/types';
import { rememberRecentFile } from './recent';
import { rememberOpenPaths, takeRecoveryPaths } from './recovery';
import { useSettings } from './settings';
import { useLang } from '../lang/react';

// ---------------------------------------------------------------------------
// Модель
// ---------------------------------------------------------------------------

/**
 * Список документов прошлого сеанса.
 *
 * Хранится рядом с настройками, но отдельно от них: это не предпочтение, а
 * состояние — и сбрасывается само, когда документы закрывают.
 */
const SESSION_KEY = 'marinpdf.session.v1';

/**
 * Путь резервной копии: `имя.bak.pdf` рядом с файлом.
 *
 * Расширение остаётся на месте — иначе проводник не отличит копию от
 * листа, а при double-click по ней не найдёт программу.
 */
function backupPath(path: string): string {
  const cut = Math.max(path.lastIndexOf('\\'), path.lastIndexOf('/'));
  const name = cut >= 0 ? path.slice(cut + 1) : path;
  const dot = name.lastIndexOf('.');
  const stem = dot > 0 ? name.slice(0, dot) : name;
  const ext = dot > 0 ? name.slice(dot) : '';
  const folder = cut >= 0 ? path.slice(0, cut + 1) : '';
  return `${folder}${stem}.bak${ext}`;
}

/**
 * Документы прошлого сеанса — прочитать из хранилища.
 *
 * Отдельной функцией, а не строкой в эффекте: список надо взять **до**
 * того, как запись его перепишет, а эффекты идут по порядку объявления.
 */
function readSession(): string[] {
  try {
    const raw = window.localStorage.getItem(SESSION_KEY);
    const parsed = raw ? (JSON.parse(raw) as unknown) : [];
    if (!Array.isArray(parsed)) return [];
    return parsed.filter((item): item is string => typeof item === 'string');
  } catch {
    return [];
  }
}

export interface OpenDocument {
  id: string;
  /** Путь к файлу, с которым работает ядро. Для DjVu и офисных форматов это
   *  путь к сконвертированной копии. */
  path: string;
  /** Путь к тому, что выбрал пользователь. Показывается в заголовке. */
  originalPath: string;
  name: string;
  password?: string;
  info?: DocumentInfo;
  /**
   * Пропуск к документу для протокола `pdfpage://`.
   *
   * По нему собираются адреса картинок — листа в просмотрщике, эскиза в
   * панели слева, снимка области. Пропуск новый после каждой перезагрузки
   * документа, поэтому правка «на месте» меняет все адреса разом, и старой
   * картинке взяться неоткуда. Пусто — документ ещё открывается.
   */
  pageToken?: string;
  /** Документ был получен конвертацией из другого формата. */
  converted: boolean;
  /**
   * Документ создан здесь и на диске пользователя ещё не существует.
   *
   * Живёт во временном каталоге, поэтому «Сохранить» для него означает то же,
   * что «Сохранить как»: писать поверх черновика в `%TEMP%` бессмысленно —
   * пользователь его не найдёт и при следующей чистке системы потеряет.
   */
  isNew?: boolean;
  /**
   * Файл документа (`originalPath`) лежит во временной папке приложения, хотя
   * открыт как обычный: скан, сохранённый туда, куда указывал диалог, или
   * черновик, открытый из проводника.
   *
   * Правок в нём может и не быть, а потерять его всё равно легко: человек его
   * там не найдёт, а очистка диска удалит. Поэтому такой документ ведётся как
   * ещё не сохранённый — закрытие спрашивает, «Сохранить» спрашивает имя. От
   * `isNew` отличается тем, что вопрос задаётся и без правок: пустой новый лист
   * терять не жалко, а отсканированную пачку листов — жалко. Решает ядро
   * (`claimScratchFile`): где его временная папка, знает только оно. Оно же
   * продлевает файлу срок: сутки до уборки считаются с последнего открытия.
   */
  temporary?: boolean;
  /**
   * В `path` лежит правка, которой ещё нет в файле пользователя.
   *
   * Операции над страницами пересобирают документ целиком и пишут результат
   * во временный файл — писать поверх открытого оригинала нельзя, он ещё
   * нужен как источник. Пока флаг поднят, пользователь видит правку, а его
   * файл на диске не тронут.
   */
  dirty?: boolean;
  /**
   * Пути к предыдущим состояниям документа — это «Отменить» на уровне файла.
   *
   * Разметка теперь ложится в документ сама, без кнопки «Применить», и без
   * такой истории отменить последний штрих стало бы нечем: в списке разметки
   * его уже нет, он в файле. Каждая правка «на месте» пишет новый временный
   * файл, а прежний никуда не девается — вернуться к нему значит просто
   * переоткрыть документ на старом пути.
   */
  history?: string[];
  /** То же вперёд — заполняется отменой. */
  future?: string[];
  loading: boolean;
  error?: string;
  /**
   * Машиночитаемый код ошибки открытия.
   *
   * Раньше код терялся: в состояние попадала только строка, и окно ввода
   * пароля показывалось по совпадению в тексте («/парол/i»). Это ловило и
   * чужую ошибку — «файл защищён паролем на сервере» — и, наоборот, пропускало
   * настоящую, если ядро перепишет формулировку. Код от ядра однозначен.
   */
  errorCode?: CoreError['code'];
}

export interface Notice {
  id: string;
  /**
   * Вид сообщения — по смыслу результата.
   *
   * `success` — получилось (зелёный), `error` — не получилось (красный),
   * `warning` — получилось, но с оговоркой (жёлтый), `info` — заметка без
   * результата (нейтральный), `progress` — работа идёт.
   */
  kind: 'success' | 'error' | 'info' | 'warning' | 'progress';
  title: string;
  detail?: string;
  /** Для длительных операций: 0…1. */
  progress?: number;
  /** Пути, которые можно показать в проводнике. */
  outputs?: string[];
}

interface State {
  documents: OpenDocument[];
  activeId: string | null;
  notices: Notice[];
  /** Открытый инструмент. `null` — только просмотр. */
  activeTool: string | null;
  busy: boolean;
}

type Action =
  | { type: 'open-start'; document: OpenDocument }
  | { type: 'open-done'; id: string; info: DocumentInfo; pageToken: string }
  | { type: 'open-failed'; id: string; error: string; errorCode?: CoreError['code'] }
  | { type: 'text-layer'; id: string; report: TextLayerReport }
  | { type: 'close'; id: string }
  | { type: 'close-all' }
  | { type: 'activate'; id: string }
  | { type: 'set-password'; id: string; password: string }
  | { type: 'replace-path'; id: string; path: string }
  | { type: 'edited'; id: string; path: string }
  | { type: 'step'; id: string; direction: 'back' | 'forward' }
  | { type: 'saved'; id: string; path: string; pageToken?: string; temporary?: boolean }
  | { type: 'notice'; notice: Notice }
  | { type: 'dismiss-notice'; id: string }
  | { type: 'tool'; tool: string | null }
  | { type: 'busy'; busy: boolean };

const initialState: State = {
  documents: [],
  activeId: null,
  notices: [],
  activeTool: null,
  busy: false,
};

function patch(state: State, id: string, change: Partial<OpenDocument>): State {
  return {
    ...state,
    documents: state.documents.map((doc) => (doc.id === id ? { ...doc, ...change } : doc)),
  };
}

function reducer(state: State, action: Action): State {
  switch (action.type) {
    case 'open-start':
      return {
        ...state,
        documents: [...state.documents, action.document],
        activeId: action.document.id,
      };

    case 'open-done':
      return patch(state, action.id, {
        info: action.info,
        pageToken: action.pageToken,
        loading: false,
        error: undefined,
        errorCode: undefined,
      });

    case 'open-failed':
      return patch(state, action.id, {
        loading: false,
        error: action.error,
        errorCode: action.errorCode,
      });

    case 'text-layer': {
      const info = state.documents.find((doc) => doc.id === action.id)?.info;
      // Вкладку закрыли, пока считался признак, или структуру документа
      // разобрать не удалось — тогда страницы остаются без отметки.
      if (!info || !action.report.available) return state;
      const pages = info.pages.map((page, index) => {
        const hasText = action.report.pages[index];
        return hasText === undefined ? page : { ...page, hasText };
      });
      return patch(state, action.id, {
        info: {
          ...info,
          pages,
          scannedRatio: action.report.scannedRatio,
          hasXmpMetadata: action.report.hasXmpMetadata,
        },
      });
    }

    case 'close': {
      const documents = state.documents.filter((doc) => doc.id !== action.id);
      // Закрыли активную вкладку — переходим на соседнюю, а не в пустоту.
      const activeId =
        state.activeId === action.id
          ? documents[documents.length - 1]?.id ?? null
          : state.activeId;
      return { ...state, documents, activeId };
    }

    case 'close-all':
      return { ...state, documents: [], activeId: null, activeTool: null };

    case 'activate':
      return { ...state, activeId: action.id };

    case 'set-password':
      return patch(state, action.id, { password: action.password });

    case 'replace-path':
      return patch(state, action.id, { path: action.path });

    case 'edited': {
      const document = state.documents.find((doc) => doc.id === action.id);
      // Глубина истории ограничена: каждый шаг — это файл во временной папке.
      const history = [...(document?.history ?? []), document?.path ?? action.path].slice(-40);
      return patch(state, action.id, {
        path: action.path,
        dirty: true,
        history,
        future: [],
      });
    }

    case 'step': {
      const document = state.documents.find((doc) => doc.id === action.id);
      if (!document) return state;
      if (action.direction === 'back') {
        const history = [...(document.history ?? [])];
        const previous = history.pop();
        if (previous === undefined) return state;
        return patch(state, action.id, {
          path: previous,
          history,
          future: [document.path, ...(document.future ?? [])],
          // Отменили всё до последнего шага — значит, на диске и на экране
          // снова одно и то же.
          dirty: history.length > 0,
        });
      }
      const future = [...(document.future ?? [])];
      const next = future.shift();
      if (next === undefined) return state;
      return patch(state, action.id, {
        path: next,
        future,
        history: [...(document.history ?? []), document.path],
        dirty: true,
      });
    }

    case 'saved': {
      const document = state.documents.find((doc) => doc.id === action.id);
      return patch(state, action.id, {
        path: action.path,
        originalPath: action.path,
        name: action.path.split(/[\\/]/).pop() ?? action.path,
        // После записи на диск документ перестаёт быть «конвертированным»:
        // файл пользователя теперь и есть этот PDF.
        converted: false,
        // И «новым» тоже: место на диске у него теперь есть. Иначе каждое
        // следующее «Сохранить» снова спрашивало бы имя, а файл пользователя
        // числился бы черновиком (см. `draftsOf`).
        isNew: false,
        // Место теперь своё — если только человек не выбрал в диалоге ту же
        // временную папку. Тогда документ остаётся несохранённым: иначе он
        // закрылся бы без вопроса, оставшись там, где его не найти.
        temporary: action.temporary ?? false,
        dirty: false,
        // Записали на диск — предыдущие черновики больше ни на что не годятся.
        history: [],
        future: [],
        // Пропуск уже ведёт на сохранённый файл: черновик, на который он
        // указывал, сейчас уйдёт на удаление.
        pageToken: action.pageToken ?? document?.pageToken,
      });
    }

    case 'notice': {
      // Уведомление с тем же идентификатором обновляется, а не дублируется —
      // так работает индикатор прогресса.
      const existing = state.notices.some((n) => n.id === action.notice.id);
      return {
        ...state,
        notices: existing
          ? state.notices.map((n) => (n.id === action.notice.id ? action.notice : n))
          : [...state.notices, action.notice].slice(-5),
      };
    }

    case 'dismiss-notice':
      return { ...state, notices: state.notices.filter((n) => n.id !== action.id) };

    case 'tool':
      return { ...state, activeTool: action.tool };

    case 'busy':
      return { ...state, busy: action.busy };

    default:
      return state;
  }
}

// ---------------------------------------------------------------------------
// Очередь правок
// ---------------------------------------------------------------------------

/**
 * Правки одного документа идут по очереди.
 *
 * Правка «на месте» пересобирает документ целиком: читает текущий файл и
 * пишет новый. Две правки, начатые одновременно, читали бы один и тот же файл
 * — и вторая стёрла бы первую: человек увидел бы, что половина работы
 * пропала, и «Отменить» не помогла бы, потому что в историю попала бы только
 * вторая.
 *
 * Очередь на документ, а не на всё приложение: правки разных документов
 * идут параллельно, как и прежде.
 */
const editQueues = new Map<string, Promise<unknown>>();

function queueEdit<T>(id: string, task: () => Promise<T>): Promise<T> {
  const previous = editQueues.get(id) ?? Promise.resolve();
  const next = previous.then(task);
  // Ошибка не должна рвать очередь: следующая правка должна всё равно дойти
  // до дела.
  const settled = next.catch(() => undefined);
  editQueues.set(id, settled);
  void settled.then(() => {
    // Очередь опустела — убираем запись, чтобы карта не росла.
    if (editQueues.get(id) === settled) editQueues.delete(id);
  });
  return next;
}

// ---------------------------------------------------------------------------
// Черновики
// ---------------------------------------------------------------------------

/**
 * Временные файлы, которые держат открытые документы: текущий файл правки,
 * история и отменённое, а у нового документа — и он сам.
 *
 * Файл пользователя сюда не входит, хотя в истории он стоит первым шагом.
 * Ядро такой путь всё равно отвергло бы, но отдавать его на удаление нельзя и
 * по смыслу.
 *
 * Сюда же относится файл документа, открытого из временной папки
 * (`temporary`), — хотя при закрытии он спрашивает о сохранении, как новый.
 * «Не сохранять» оставляет его на месте, и это решение, а не недосмотр: это
 * не черновик документа, а файл, который открыли, и кнопка соседняя с
 * «Сохранить». Брошенное в каталогах операций убирает уборка при запуске
 * (`SWEEP_TAGS` в `util.rs`).
 */
function draftsOf(documents: OpenDocument[]): Set<string> {
  const own = new Set(documents.filter((doc) => !doc.isNew).map((doc) => doc.originalPath));
  const drafts = new Set<string>();
  for (const doc of documents) {
    for (const path of [doc.path, ...(doc.history ?? []), ...(doc.future ?? [])]) {
      if (!own.has(path)) drafts.add(path);
    }
  }
  return drafts;
}

/** Все пути, на которые ссылаются документы, — свои и пользователя. */
function referenced(documents: OpenDocument[]): Set<string> {
  const paths = new Set<string>();
  for (const doc of documents) {
    for (const path of [doc.originalPath, doc.path, ...(doc.history ?? []), ...(doc.future ?? [])]) {
      paths.add(path);
    }
  }
  return paths;
}

/**
 * Черновики, на которые после действия не ссылается ни один документ.
 *
 * Считается по разнице состояний, а не по каждому действию отдельно: правка
 * вытесняет из истории сорок первый шаг и стирает отменённое, «Сохранить»
 * обнуляет историю, закрытие уносит всё. Перечислять это в каждом месте —
 * верный способ однажды забыть одно, а среди черновиков бывают версии
 * документа **до** цензуры. Сверяется с `referenced`, а не с `draftsOf`:
 * черновик, ставший файлом пользователя («Сохранить как» поверх него самого),
 * удалять нельзя.
 */
function lostDrafts(before: OpenDocument[], after: OpenDocument[]): string[] {
  const kept = referenced(after);
  return [...draftsOf(before)].filter((path) => !kept.has(path));
}

/** Ответ на вопрос о несохранённых правках. */
export type CloseChoice = 'save' | 'discard' | 'cancel';

/** Вопрос, который сейчас на экране. */
export interface ClosePrompt {
  /** Документы с несохранёнными правками или из временной папки — о них и
   *  спрашиваем. */
  documents: OpenDocument[];
  /** Закрытие окна целиком, а не одной вкладки. */
  quitting: boolean;
  answer: (choice: CloseChoice) => void;
}

/** Ответ на вопрос о внешних ресурсах. */
export type ExternalChoice = 'load' | 'skip';

/** Вопрос о внешних ресурсах: какие адреса и сколько их. */
export interface ExternalPrompt {
  /** Книга, из которой эти адреса. */
  path: string;
  /** Домены: их показываем человеку. */
  domains: string[];
  /** Сколько адресов всего. */
  count: number;
}

/**
 * Дописать в документ то, что уже видно на листе, но ещё не лежит в файле, —
 * сейчас это разметка (`MarkupProvider`).
 *
 * `true` — дописывать больше нечего; `false` — запись не удалась, и правка
 * осталась только на экране.
 */
export type WriteBack = (id: string) => Promise<boolean>;

/**
 * Знает ли кто-то снаружи, что в документе есть незаписанная правка.
 *
 * Формы живут в своём провайдере, и стор о заполненных полях не знает: для
 * него документ с незаполненной формой выглядит чистым, и вкладка закрылась бы
 * молча, а поля пропали бы вместе с ней. Проба отвечает на вопрос «есть ли в
 * этом документе то, что ещё не записано», а стор складывает ответы в общий
 * признак несохранённого документа.
 */
export type UnsavedProbe = (id: string) => boolean;

// ---------------------------------------------------------------------------
// Контекст
// ---------------------------------------------------------------------------

/** Тонкая настройка правки «на месте». */
export interface EditOptions {
  /**
   * Не показывать всплывашку о ходе работы.
   *
   * Для правок, которые пользователь не запускал кнопкой: разметка ложится в
   * документ сама, и сообщение на каждый штрих превратило бы угол экрана в
   * ленту новостей. Об ошибке говорим вслух в любом случае.
   */
  quiet?: boolean;
  /**
   * Разобрать ошибку ядра самому.
   *
   * Вернуть `true` — значит «это не сбой»: всплывашка «не выполнено» не нужна,
   * документ не трогаем, а что сказать человеку — решает вызывающий. Нужно
   * там, где ядро отвечает ошибкой на понятный отказ, а не на поломку.
   * Пустой результат («ноль») сюда не относится — для него `unchanged`.
   */
  handle?: (error: unknown) => boolean;
  /**
   * Ответ ядра «ничего не изменилось»: файл не подменяем, документ не
   * переоткрываем, историю правок не пополняем. Что сказать человеку —
   * решает вызывающий.
   */
  unchanged?: (result: unknown) => boolean;
  /**
   * Страницы, которых коснулась правка.
   *
   * После правки «на месте» файл под пропуском меняется, а сам пропуск
   * остаётся прежним: адреса остальных страниц не меняются, и их картинки
   * приходят из кэша ядра сразу. Пусто — правка могла тронуть любую страницу,
   * и тогда перерисовывается всё.
   */
  pages?: number[];
}

interface StoreValue extends State {
  active: OpenDocument | null;
  dispatch: Dispatch<Action>;
  openFiles: (paths: string[]) => Promise<void>;
  /**
   * Закрыть вкладку. С несохранёнными правками сначала спрашивает
   * «Сохранить / Не сохранять / Отмена»; `false` — вкладка осталась.
   */
  closeDocument: (id: string) => Promise<boolean>;
  /** Вопрос о несохранённых правках, если он сейчас задан. */
  closePrompt: ClosePrompt | null;
  /** Вопрос о внешних ресурсах книги, если он сейчас задан. */
  externalPrompt: ExternalPrompt | null;
  /** Ответ на вопрос о внешних ресурсах: тянуть картинки по сети или нет. */
  answerExternal: (choice: ExternalChoice) => void;
  /**
   * Подключить того, кто дописывает отложенное (`WriteBack`). Стор зовёт его
   * перед вопросом о закрытии и перед сохранением. Возвращает отключение.
   */
  registerWriteBack: (writer: WriteBack) => () => void;
  /**
   * Подключить того, кто знает о незаписанных правках извне (`UnsavedProbe`).
   * Стор спрашивает его перед вопросом о закрытии. Возвращает отключение.
   */
  registerUnsaved: (probe: UnsavedProbe) => () => void;
  /**
   * Есть ли в документе несохранённые правки — свои и сторонние.
   */
  hasUnsaved: (id: string) => boolean;
  reload: (id: string) => Promise<void>;
  notify: (notice: Omit<Notice, 'id'> & { id?: string }) => string;
  dismiss: (id: string) => void;
  /** Обёртка для операций: показывает ход работы и разбирает ошибки ядра. */
  runTask: <T>(title: string, task: () => Promise<T>) => Promise<T | null>;
  setTool: (tool: string | null) => void;
  sourceOf: (doc: OpenDocument, pages?: string) => SourceRef;
  /**
   * Операция над страницами прямо в открытом документе.
   *
   * Результат пишется во временный файл, документ переоткрывается на него, а
   * файл пользователя остаётся прежним до «Сохранить». Так правки видно сразу
   * и они складываются друг с другом — а раньше каждая операция создавала
   * отдельный файл на диске, и открытый документ не менялся вовсе.
   */
  editInPlace: (
    doc: OpenDocument,
    title: string,
    run: (source: SourceRef, output: string) => Promise<unknown>,
    options?: EditOptions,
  ) => Promise<boolean>;
  /**
   * Шаг назад по истории правок документа: разметка, повороты, обрезка.
   *
   * Возвращает `false`, если отменять нечего.
   */
  undoEdit: (doc: OpenDocument) => Promise<boolean>;
  /** Шаг вперёд — по тому, что отменили. */
  redoEdit: (doc: OpenDocument) => Promise<boolean>;
  /** Создать пустой документ и открыть его новой вкладкой. */
  createDocument: () => Promise<void>;
  /** `true` — записано (или записывать было нечего). */
  saveDocument: (doc: OpenDocument) => Promise<boolean>;
  /** Записать правки в новый файл и продолжить работу уже с ним. */
  saveDocumentAs: (doc: OpenDocument) => Promise<boolean>;
}

const StoreContext = createContext<StoreValue | null>(null);

let noticeCounter = 0;

export function StoreProvider({ children }: { children: ReactNode }) {
   const { t } = useLang();
  const [state, applyAction] = useReducer(reducer, initialState);

  // Состояние «на сейчас», не дожидаясь перерисовки.
  //
  // Асинхронным цепочкам — сохранить всё перед закрытием окна, дописать
  // правку в документ, который тем временем закрыли, — нужно знать, что в
  // сторе после `await`, а `state` из замыкания застывает на том рендере, где
  // цепочка началась. Редьюсер чистый, и те же действия в том же порядке дают
  // ссылке то же состояние, что получит React.
  const latest = useRef(initialState);

  // Черновики удаляются по одному вызову за раз, в порядке действий: так
  // закрытие окна может дождаться всех разом.
  const discarding = useRef<Promise<void>>(Promise.resolve());
  const discard = useCallback((paths: string[]) => {
    if (paths.length === 0) return;
    discarding.current = discarding.current
      .then(() => api.discardDrafts(paths))
      .then(
        () => undefined,
        () => undefined,
      );
  }, []);

  const dispatch = useCallback(
    (action: Action) => {
      const before = latest.current;
      const after = reducer(before, action);
      latest.current = after;
      applyAction(action);
      // Черновик уходит ровно тогда, когда на него перестал ссылаться
      // последний документ. Почему по разнице — у `lostDrafts`.
      if (after.documents !== before.documents) {
        discard(lostDrafts(before.documents, after.documents));
      }
    },
    [discard],
  );

  const isOpen = useCallback(
    (id: string) => latest.current.documents.some((doc) => doc.id === id),
    [],
  );
  // Предпочитаемый конвертер офисных документов спрашиваем здесь, а не в
  // каждом месте, откуда открывают файлы: открытие — одна дорога, и развилка
  // на ней должна быть одна.
  const { officeEngine, viewer, files } = useSettings();

  const notify = useCallback(
    (notice: Omit<Notice, 'id'> & { id?: string }) => {
      const id = notice.id ?? `notice-${++noticeCounter}`;
      dispatch({ type: 'notice', notice: { ...notice, id } });
      return id;
    },
    [dispatch],
  );

  const dismiss = useCallback(
    (id: string) => {
      dispatch({ type: 'dismiss-notice', id });
    },
    [dispatch],
  );

  /**
   * Вопрос о внешних ресурсах книги: тянуть ли картинки по сети.
   *
   * Книга может ссылаться на чужие адреса. Сама она сеть не трогает: список
   * собирается при разборе, а решение принимает человек — и только те адреса,
   * что прошли проверку, идут в загрузку.
   */
  const [externalPrompt, setExternalPrompt] = useState<ExternalPrompt | null>(null);
  const externalResolve = useRef<((choice: ExternalChoice) => void) | null>(null);

  const askExternal = useCallback(
    (path: string, resources: BookExternalResource[]) =>
      new Promise<ExternalChoice>((resolve) => {
        const domains = [...new Set(resources.map((item) => item.domain))];
        externalResolve.current = resolve;
        setExternalPrompt({ path, domains, count: resources.length });
      }),
    [],
  );

  /** Ответ на вопрос о внешних ресурсах. */
  const answerExternal = useCallback((choice: ExternalChoice) => {
    const resolve = externalResolve.current;
    externalResolve.current = null;
    setExternalPrompt(null);
    resolve?.(choice);
  }, []);

  const loadDocument = useCallback(
    async (id: string, path: string, password?: string, edit?: { pages?: number[] }) => {
      try {
        const source: SourceRef = { path, password: password ?? null };
        // Пропуск берём до того, как объявим документ открытым: просмотрщик
        // начинает запрашивать страницы, как только у него появляется
        // геометрия, и без пропуска первый же адрес был бы недействителен.
        //
        // Эскизы здесь больше не считаются вовсе. Раньше открытие файла
        // упиралось в растеризацию **всех** его страниц — на документе в
        // тысячу листов это минуты, хотя на экране помещается полтора
        // десятка. Теперь панель слева просит их по одному, по мере
        // прокрутки, тем же протоколом, что и сам лист.
        const [info, pageToken] = await Promise.all([
          api.documentInfo(source),
          // Правка «на месте»: файл сменился, а пропуск остаётся прежним —
          // меняются адреса только тех страниц, которых правка коснулась.
          (edit ? api.repointPageAccess(id, source, edit.pages ?? null) : Promise.resolve(null)).then(
            (token) => token ?? api.grantPageAccess(id, source),
          ),
        ]);
        if (edit) invalidatePages(pageToken, edit.pages ?? null);
        // Вкладку закрыли, пока документ открывался: пропуск, выданный
        // закрытой вкладке, держал бы в ядре путь и кэш картинок до выхода.
        if (!isOpen(id)) {
          void api.revokePageAccess(id).catch(() => undefined);
          return;
        }
        dispatch({ type: 'open-done', id, info, pageToken });
        // Признак текстового слоя приходит отдельным запросом: он требует
        // разбора структуры документа, а открытие вкладки обходится одним
        // PDFium. Вкладка уже открыта, поэтому ответ просто дописывается.
        void api
          .documentTextLayer(source)
          .then((report) => {
            if (isOpen(id)) dispatch({ type: 'text-layer', id, report });
          })
          .catch(() => undefined);
        // Недавние файлы: путь пользователя, а не рабочая копия (у DjVu и
        // офисных документов она лежит во временной папке и не в списке
        // нужна).
        const opened = latest.current.documents.find((doc) => doc.id === id);
        rememberRecentFile(
          opened?.originalPath ?? path,
          opened?.name ?? path.split(/[\\/]/).pop() ?? path,
          info.pageCount,
        );
      } catch (error) {
        const failure = error instanceof CoreFailure ? error : null;
        dispatch({
          type: 'open-failed',
          id,
          error: failure?.message ?? String(error),
          errorCode: failure?.code,
        });
        if (failure?.needsPassword) {
          notify({
            kind: 'error',
            title: t('app.store.password.title'),
            detail: t('app.store.password.detail'),
          });
        }
      }
    },
    [dispatch, isOpen, notify, t],
  );

  const openFiles = useCallback(
    async (paths: string[]) => {
      for (const original of paths) {
        const id = `doc-${++noticeCounter}-${Date.now()}`;
        const name = original.split(/[\\/]/).pop() ?? original;
        // Открытие — одна дорога для всего: файла из проводника, скана.
        // Поэтому временную папку проверяем здесь, а не в каждом инструменте,
        // который открывает свой результат вкладкой. До того, как вкладка
        // появится: Ctrl+W сразу после открытия не должен успеть закрыть
        // документ без вопроса. Не ответило ядро — считаем файл своим:
        // так документ ведёт себя ровно как до появления признака.
        const temporary = await api.claimScratchFile(original).catch(() => false);

        dispatch({
          type: 'open-start',
          document: {
            id,
            path: original,
            originalPath: original,
            name,
            converted: false,
            temporary,
            loading: true,
          },
        });

        try {
          // DjVu и офисные документы прозрачно превращаются в PDF.
          const kind = await api.classifyFile(original);
          let workingPath = original;
          if (kind !== 'pdf') {
            notify({
              kind: 'progress',
              title: t('app.store.convert.title', { name: name }),
              id: `convert-${id}`,
            });
            // Книга DjVu идёт листами — ход виден на шкале: «12 из 300».
            // Книга текстом тоже идёт листами: число листов книга знает
            // только по ходу вёрстки, поэтому итог — оценка, а не точное
            // число, и она уточняется на глазах.
            let best = 0;
            const stop = await api.onConvertProgress((update) => {
              if (update.source !== original || update.total === 0) return;
              // Полоса не должна пятиться назад, когда оценка уточняется.
              best = Math.max(best, update.done / update.total);
              notify({
                kind: 'progress',
                title: t('app.store.convert.title', { name: name }),
                detail:
                  kind === 'book'
                    ? t('app.store.convert.pagesApprox', { done: update.done, total: update.total })
                    : t('app.store.convert.pages', { done: update.done, total: update.total }),
                progress: best,
                id: `convert-${id}`,
              });
            });
            try {
              let opened = await api.openAsPdf(original, officeEngine);
              workingPath = opened.path;
              // Книга ссылается на картинки по сети. Сама сеть не трогается:
              // спрашиваем человека, и только по его согласию адреса идут в
              // загрузку — те, что прошли проверку.
              const missing = opened.external.filter((item) => !item.cached);
              if (missing.length > 0) {
                const choice = await askExternal(original, missing);
                if (choice === 'load') {
                  notify({
                    kind: 'progress',
                    title: t('app.store.images.title', { name: name }),
                    id: `convert-${id}`,
                  });
                  const fetched = await api.bookFetchExternal(original);
                  dismiss(`convert-${id}`);
                  if (fetched.failed.length > 0) {
                    notify({
                      kind: 'error',
                      title: t('app.store.images.failed', { count: fetched.failed.length }),
                      detail: fetched.failed
                        .slice(0, 3)
                        .map((item) => `${item.url} — ${item.reason}`)
                        .join('; '),
                    });
                  }
                  // Книгу пересобираем: теперь картинки на месте. Замечания к
                  // разбору тоже свежие: картинка, до которой не дошли, теперь
                  // на месте, и потерялось меньше.
                  opened = await api.openAsPdf(original, officeEngine);
                  workingPath = opened.path;
                }
              }
              // Замечания к разбору: часть оформления при разборе книги могла
              // потеряться, и человек должен узнать об этом сразу, при
              // открытии, — иначе узнает лишь тогда, когда сам начнёт искать
              // пропавший рисунок.
              if (opened.notes.length > 0) {
                const shown = opened.notes.slice(0, 3).join('; ');
                const rest = opened.notes.length - 3;
                notify({
                  kind: 'warning',
                  title: t('app.store.notes.title', { count: opened.notes.length }),
                  detail: rest > 0 ? t('app.store.notes.more', { shown: shown, rest: rest }) : shown,
                });
              }
            } finally {
              stop();
            }
            dismiss(`convert-${id}`);
            // Книгу закрыли, не дождавшись конца: копию в PDF никто не увидит,
            // а из стора она уже не уйдёт сама — в нём её не было.
            if (!isOpen(id)) {
              discard([workingPath]);
              continue;
            }
            dispatch({ type: 'replace-path', id, path: workingPath });
          }
          await loadDocument(id, workingPath);
        } catch (error) {
          dismiss(`convert-${id}`);
          const message = error instanceof CoreFailure ? error.message : String(error);
          dispatch({
            type: 'open-failed',
            id,
            error: message,
            errorCode: error instanceof CoreFailure ? error.code : undefined,
          });
          notify({ kind: 'error', title: t('dialogs.docScanner.openFailed', { name: name }), detail: message });
        }
      }
    },
    [askExternal, discard, dismiss, dispatch, isOpen, loadDocument, notify, officeEngine, t],
  );

  /**
   * Создаёт пустой документ и открывает его новой вкладкой.
   *
   * Мимо `openFiles` намеренно: там первым делом выясняется формат файла и при
   * необходимости запускается конвертация. Здесь конвертировать нечего — файл
   * только что собрало ядро, и он заведомо PDF.
   */
  const createDocument = useCallback(async () => {
    try {
      const path = await api.newDocument();
      const id = `doc-${++noticeCounter}-${Date.now()}`;
      dispatch({
        type: 'open-start',
        document: {
          id,
          path,
          originalPath: path,
          name: t('app.store.newDocumentName'),
          converted: false,
          isNew: true,
          loading: true,
        },
      });
      await loadDocument(id, path);
    } catch (error) {
      notify({
        kind: 'error',
        title: t('app.store.createFailed'),
        detail: error instanceof CoreFailure ? error.message : String(error),
      });
    }
  }, [dispatch, loadDocument, notify, t]);

  // Файлы, пришедшие снаружи: из аргументов запуска и от второй копии.
  //
  // Двойной щелчок по PDF в проводнике раньше не работал вовсе. Ассоциация
  // объявлена, Windows приложение запускает и передаёт путь аргументом — а
  // читать этот аргумент было некому, и пользователь видел пустое окно. Если
  // же окно уже открыто, вторую копию гасит плагин «один экземпляр», и путь
  // прилетает сюда событием.
  //
  // **Все выбранные файлы.** Проводник открывает несколько файлов не одним
  // запуском, а по одному: первый поднимает программу, остальные передают
  // свои аргументы уже запущенной. Передача идёт событием, и оно пропадало:
  // программа грузится секунды, интерфейс на событие ещё не подписан — и
  // файл терялся, открывался только первый. Поэтому файлы ждут в очереди в
  // ядре (`opening`), а мы забираем её и при первом запуске, и по событию.
  //
  // `openFiles` берём через ref: он пересоздаётся при смене настроек офисного
  // движка, а переподписываться на события из-за этого незачем.
  const openFilesRef = useRef(openFiles);
  openFilesRef.current = openFiles;

  useEffect(() => {
    let stop: (() => void) | undefined;
    let cancelled = false;

    // Забрать из ядра всё, что накопилось, и открыть.
    //
    // Очередь забирается целиком и очищается, так что два забора подряд не
    // откроют один файл дважды: кому первому достался файл, тот его и открыл.
    const drain = async () => {
      const files = await api.takeOpenFiles().catch(() => [] as string[]);
      if (!cancelled && files.length) await openFilesRef.current(files);
    };

    void (async () => {
      // Подписка идёт **первой**: файл может прийти в любой момент, и очередь
      // в ядре — единственное место, где он переживает паузу между запуском
      // программы и готовностью интерфейса.
      stop = await api.onOpenFiles(() => void drain());
      if (cancelled) {
        stop?.();
        return;
      }
      await drain();
    })();

    return () => {
      cancelled = true;
      stop?.();
    };
  }, []);

  // --- Прошлый сеанс ------------------------------------------------------
  //
  // Документы, открытые при прошлом запуске, открываются снова — если человек
  // этого попросил. Хранятся только те, что лежат на диске: черновик из
  // временной папки после перезапуска уже никто не найдёт, а открывать его
  // вместо исходного — значит показать не то.
  //
  // Список пишется всегда, а восстанавливается по настройке: включить её
  // можно и через день после того, как документы закрыли.
  //
  // Список читается при первом рендере, а не в эффекте: запись переписывает
  // его, и к моменту эффекта там уже пусто.
  const [savedSession] = useState(readSession);
  // Пока список не восстановлен, запись его пропускает — иначе первый же
  // пустой набор документов стёр бы то, что мы собирались открыть.
  const restoring = useRef(savedSession.length > 0);

  /** Запомнить открытые документы — список для следующего запуска. */
  const rememberSession = useCallback((documents: OpenDocument[]) => {
    const paths = documents
      .filter((doc) => !doc.isNew && !doc.temporary)
      .map((doc) => doc.originalPath);
    // Копия в памяти: граница ошибок стоит выше провайдера и добраться до
    // состояния оттуда нельзя — пути для восстановления она берёт отсюда.
    rememberOpenPaths(paths);
    try {
      window.localStorage.setItem(SESSION_KEY, JSON.stringify([...new Set(paths)]));
    } catch {
      // Хранилище недоступно — сеанс просто не восстановится.
    }
  }, []);

  useEffect(() => {
    if (restoring.current) return;
    rememberSession(state.documents);
  }, [rememberSession, state.documents]);

  const sessionRestored = useRef(false);
  useEffect(() => {
    if (sessionRestored.current) return;
    sessionRestored.current = true;
    // Документы, открытые до сбоя интерфейса: их возвращаем, даже если
    // восстановление сеанса выключено — человек их не закрывал.
    const recovered = takeRecoveryPaths();
    if (recovered.length) {
      restoring.current = true;
      void Promise.resolve(openFilesRef.current(recovered)).finally(() => {
        restoring.current = false;
        rememberSession(latest.current.documents);
      });
      return;
    }
    if (!viewer.restoreSession || !api.isDesktop() || !savedSession.length) {
      restoring.current = false;
      rememberSession(latest.current.documents);
      return;
    }
    void Promise.resolve(openFilesRef.current(savedSession)).finally(() => {
      restoring.current = false;
      rememberSession(latest.current.documents);
    });
  }, [rememberSession, savedSession, viewer.restoreSession]);

  const reload = useCallback(
    async (id: string) => {
      const doc = state.documents.find((d) => d.id === id);
      if (doc) {
        await loadDocument(id, doc.path, doc.password);
      }
    },
    [loadDocument, state.documents],
  );

  const setTool = useCallback(
    (tool: string | null) => {
      dispatch({ type: 'tool', tool });
    },
    [dispatch],
  );

  const runTask = useCallback(
    async <T,>(title: string, task: () => Promise<T>): Promise<T | null> => {
      const id = notify({ kind: 'progress', title });
      dispatch({ type: 'busy', busy: true });
      try {
        const result = await task();
        dismiss(id);
        return result;
      } catch (error) {
        dismiss(id);
        const failure = error instanceof CoreFailure ? error : null;
        // Одно и то же сообщение не копится: повторное нажатие заменяет
        // прежнюю всплывашку, а не добавляет четвёртую такую же.
        notify({
          id: `task-error:${title}`,
          kind: 'error',
          title: t('app.store.taskFailed', { title: title }),
          detail: failure?.message ?? String(error),
        });
        return null;
      } finally {
        dispatch({ type: 'busy', busy: false });
      }
    },
    [dismiss, dispatch, notify, t],
  );

  const sourceOf = useCallback(
    (doc: OpenDocument, pages?: string): SourceRef => ({
      path: doc.path,
      pages: pages ?? null,
      password: doc.password ?? null,
    }),
    [],
  );

  /** Документ таким, какой он в сторе сейчас, — а не на рендере вызывающего. */
  const current = useCallback(
    (doc: OpenDocument) => latest.current.documents.find((item) => item.id === doc.id) ?? doc,
    [],
  );

  const editInPlace = useCallback(
    async (
      given: OpenDocument,
      title: string,
      run: (source: SourceRef, output: string) => Promise<unknown>,
      options?: EditOptions,
    ) =>
      queueEdit(given.id, async () => {
        // Правка ложится на документ в его нынешнем виде. Перед закрытием
        // разметку дописывают несколько раз подряд, без рендера между записями,
        // и документ из замыкания вызывающего ещё указывал бы на файл до
        // предыдущей записи: вторая правка легла бы мимо первой и стёрла её.
        const doc = current(given);
        // Читаем из текущего файла, пишем в новый. Иначе `lopdf` открыл бы файл
        // на чтение и на запись одновременно, а он пересобирает документ
        // целиком — источник нужен ему до последнего объекта.
        const output = await api.scratchDocument(doc.name);

        // Ошибку, которую вызывающий разбирает сам (`handle`), до общего
        // обработчика не доводим: он показал бы «не выполнено» там, где это
        // обычный пустой результат.
        const work = async (): Promise<'handled' | 'unchanged' | true> => {
          try {
            const result = await run(sourceOf(doc), output);
            // Ядро ответило «ноль»: документ тот же, поэтому файл не
            // подменяем и документ не переоткрываем.
            if (options?.unchanged?.(result)) return 'unchanged';
            return true;
          } catch (error) {
            if (options?.handle?.(error)) return 'handled';
            throw error;
          }
        };

        // Тихий режим — для правок, которые пользователь не запускал кнопкой.
        // Разметка применяется сама, и всплывашка «Применение разметки» на
        // каждый штрих превратила бы угол экрана в ленту новостей. Об ошибке
        // говорим по-прежнему вслух: молча потерянная правка — худшее из зол.
        let done: boolean | null;
        if (options?.quiet) {
          try {
            done = (await work()) === true;
          } catch (error) {
            const failure = error instanceof CoreFailure ? error : null;
            notify({
              kind: 'error',
              title: t('app.store.taskFailed', { title: title }),
              detail: failure?.message ?? String(error),
            });
            done = null;
          }
        } else {
          done = (await runTask(title, work)) === true;
        }
        // Правка не вышла, ошибку разобрал вызывающий или документ закрыли,
        // пока она шла. Файл в истории так и не появится, поэтому сам из стора
        // не уйдёт — убираем его здесь.
        if (!done || !isOpen(doc.id)) {
          discard([output]);
          return false;
        }

        dispatch({ type: 'edited', id: doc.id, path: output });
        await loadDocument(doc.id, output, doc.password, { pages: options?.pages });
        return true;
      }),
    [current, discard, dispatch, isOpen, loadDocument, notify, runTask, sourceOf, t],
  );

  /** Шаг назад по истории правок документа. */
  const undoEdit = useCallback(
    async (doc: OpenDocument) => {
      const previous = doc.history?.[doc.history.length - 1];
      if (previous === undefined) return false;
      dispatch({ type: 'step', id: doc.id, direction: 'back' });
      await loadDocument(doc.id, previous, doc.password, {});
      return true;
    },
    [dispatch, loadDocument],
  );

  /** Шаг вперёд — по тому, что отменили. */
  const redoEdit = useCallback(
    async (doc: OpenDocument) => {
      const next = doc.future?.[0];
      if (next === undefined) return false;
      dispatch({ type: 'step', id: doc.id, direction: 'forward' });
      await loadDocument(doc.id, next, doc.password, {});
      return true;
    },
    [dispatch, loadDocument],
  );

  /**
   * Документ записан в `target`: стор переходит на него, черновики уходят.
   *
   * Пропуск к картинкам листа выдаётся заново **до** этого. Он вёл на
   * черновик, а черновик вместе с `saved` отдаётся на удаление — и страницы,
   * которых ещё нет в кэше, рисовать стало бы не из чего.
   */
  const settleSaved = useCallback(
    async (doc: OpenDocument, target: string) => {
      const [pageToken, temporary] = await Promise.all([
        isOpen(doc.id)
          ? api
              .grantPageAccess(doc.id, { path: target, password: doc.password ?? null })
              .catch(() => undefined)
          : undefined,
        // Диалог сохранения помнит последнюю папку, и ею могла оказаться
        // временная. Тогда документ по-прежнему без своего места.
        api.claimScratchFile(target).catch(() => false),
      ]);
      dispatch({ type: 'saved', id: doc.id, path: target, pageToken, temporary });
    },
    [dispatch, isOpen],
  );

  // Кто дописывает отложенное. Разметку пишет `MarkupProvider` сам, по
  // таймеру через 0,8 с после штриха, — а стор просит его поторопиться, когда
  // ждать нельзя. Регистрацией, а не импортом: разметка вложена в стор и сама
  // от него зависит.
  const writeBacks = useRef(new Set<WriteBack>());

  const registerWriteBack = useCallback((writer: WriteBack) => {
    writeBacks.current.add(writer);
    return () => {
      writeBacks.current.delete(writer);
    };
  }, []);

  // Кто ещё знает о несохранённых правках: формы живут в своём провайдере, и
  // стор их не видит. Регистрацией, а не импортом: формы вложены в стор и
  // сами от него зависят.
  const probes = useRef(new Set<UnsavedProbe>());

  const registerUnsaved = useCallback((probe: UnsavedProbe) => {
    probes.current.add(probe);
    return () => {
      probes.current.delete(probe);
    };
  }, []);

  /**
   * Есть ли в документе несохранённые правки — свои и сторонние.
   *
   * Общий признак: его спрашивают и вкладка, и вопрос о закрытии. Заполненное
   * поле формы — правка тоже, но стор о ней не знает: значения лежат в
   * провайдере форм, а не в документе.
   */
  const hasUnsaved = useCallback((id: string) => {
    const doc = latest.current.documents.find((item) => item.id === id);
    if (!doc) return false;
    if (doc.dirty || doc.temporary) return true;
    for (const probe of probes.current) {
      if (probe(id)) return true;
    }
    return false;
  }, []);

  /** Дописывает отложенное и ждёт конца записи. Возвращает, где не вышло. */
  const writePending = useCallback(async (ids: string[]) => {
    const failed = new Set<string>();
    for (const id of ids) {
      for (const writer of writeBacks.current) {
        if (!(await writer(id))) failed.add(id);
      }
    }
    return failed;
  }, []);

  /**
   * Перед записью на диск: дописать то, что видно на листе.
   *
   * Штрих, проведённый за миг до Ctrl+S, в файле ещё не лежит, а сохраняет
   * человек то, что видит. То же с заполненными полями формы. Не дописалось —
   * не сохраняем вовсе: «Файл сохранён» поверх правки, которой в файле нет, —
   * это потеря, о которой узнают, только открыв файл снова.
   */
  const writeBeforeSave = useCallback(
    async (doc: OpenDocument) => {
      if ((await writePending([doc.id])).size === 0) return true;
      notify({
        kind: 'error',
        title: t('app.store.notSaved.title'),
        detail: t('app.store.editNotWritten'),
      });
      return false;
    },
    [notify, writePending, t],
  );

  const saveDocumentAs = useCallback(
    async (given: OpenDocument) => {
      if (!(await writeBeforeSave(given))) return false;
      const doc = current(given);
      // У нового документа и у книги из временной папки нет оригинала, копией
      // или правкой которого было бы сохранённое, — имя предлагается как есть.
      // А каталог ядро предложит не временный, а «Документы».
      const unplaced = doc.isNew || doc.temporary;
      const suffix = unplaced ? '' : doc.dirty ? 'правка' : 'копия'; // lang-allow: суффикс имени выходного файла
      const target = await api.pickSavePath(
        await api.suggestOutput(doc.originalPath, suffix, 'pdf'),
      );
      if (!target) return false;
      const result = await runTask(t('settings.files.section.saving'), () => api.copyDocument(doc.path, target));
      if (result === null) return false;
      await settleSaved(doc, target);
      notify({ kind: 'success', title: t('app.store.saved.title'), outputs: [target] });
      return true;
    },
    [current, notify, runTask, settleSaved, writeBeforeSave, t],
  );

  const saveDocument = useCallback(
    async (given: OpenDocument) => {
      if (!(await writeBeforeSave(given))) return false;
      // Свежий снимок: разметка могла лечь в документ только что, и
      // сохранить нужно её, а не то, что было до неё.
      const doc = current(given);
      // У документа, полученного конвертацией, «сохранить на место» означало бы
      // положить PDF поверх .docx. Такого пользователь не ждёт — спрашиваем имя.
      // У только что созданного «на месте» вообще нет: его место во временном
      // каталоге, и оставлять его там — значит потерять. То же у документа,
      // открытого из временной папки, — правок в нём может и не быть.
      if (doc.converted || doc.isNew || doc.temporary) {
        return saveDocumentAs(doc);
      }
      if (!doc.dirty) return true;
      // Резервная копия прежней версии — по желанию человека. Копия нужна
      // **до** перезаписи: после перезаписи прежней версии уже нет.
      if (files.backupOnSave) {
        await api.copyDocument(doc.originalPath, backupPath(doc.originalPath)).catch(() => undefined);
      }
      const result = await runTask(t('settings.files.section.saving'), () =>
        api.copyDocument(doc.path, doc.originalPath),
      );
      if (result === null) return false;
      await settleSaved(doc, doc.originalPath);
      notify({
        kind: 'success',
        title: t('app.store.saved.detail'),
        outputs: [doc.originalPath],
      });
      return true;
    },
    [current, files.backupOnSave, notify, runTask, saveDocumentAs, settleSaved, writeBeforeSave, t],
  );

  // --- Закрытие ---------------------------------------------------------

  const [closePrompt, setClosePrompt] = useState<ClosePrompt | null>(null);
  // Закрытие — одно за раз. Ctrl+W ещё раз или крестик окна, пока на экране
  // вопрос, второго вопроса поверх первого не поднимают.
  const closing = useRef(false);

  const ask = useCallback(
    (documents: OpenDocument[], quitting: boolean) =>
      new Promise<CloseChoice>((resolve) => {
        setClosePrompt({
          documents,
          quitting,
          answer: (choice) => {
            setClosePrompt(null);
            resolve(choice);
          },
        });
      }),
    [],
  );

  /**
   * Спрашивает о несохранённых правках и сохраняет, если велено.
   *
   * `false` — закрывать нельзя: человек нажал «Отмена», не выбрал имя файла
   * или запись не удалась. Во всех трёх случаях правки ещё только на экране,
   * и закрыть документ значило бы их потерять.
   */
  const settleUnsaved = useCallback(
    async (ids: string[], quitting: boolean) => {
      // Разметка ложится в файл сама, но через 0,8 с после штриха, — а Ctrl+W
      // бывает и раньше, и окно закрывают со штрихом, брошенным на соседней
      // вкладке. `dirty` о таком штрихе ещё не знает, и закрыть молча значило
      // бы его потерять. Поэтому сначала дописываем и ждём конца записи: тогда
      // штрих — обычная правка, и спрашиваем о нём, как о любой другой. Не
      // дописался — всё равно правка, только экранная.
      const unwritten = await writePending(ids);
      // Документ из временной папки — даже без правок: закрыть его молча
      // значит оставить единственную копию там, где её не найти.
      const unsaved = latest.current.documents.filter(
        (doc) => ids.includes(doc.id) && (hasUnsaved(doc.id) || unwritten.has(doc.id)),
      );
      if (unsaved.length === 0) return true;
      const choice = await ask(unsaved, quitting);
      if (choice !== 'save') return choice === 'discard';
      // Недописанную разметку `saveDocument` пробует дописать ещё раз, а не
      // выйдет — не сохраняет, и вкладка остаётся открытой.
      for (const doc of unsaved) {
        if (isOpen(doc.id) && !(await saveDocument(doc))) return false;
      }
      return true;
    },
    [ask, hasUnsaved, isOpen, saveDocument, writePending],
  );

  const closeDocument = useCallback(
    async (id: string) => {
      if (closing.current) return false;
      closing.current = true;
      try {
        if (!(await settleUnsaved([id], false))) return false;
        if (!isOpen(id)) return true;
        // Пропуск забираем у ядра: вместе с ним оно выбросит и кэш картинок этого
        // документа, а он измеряется десятками мегабайт.
        void api.revokePageAccess(id).catch(() => undefined);
        // Черновики вкладки уходят на удаление вместе с этим действием.
        dispatch({ type: 'close', id });
        return true;
      } finally {
        closing.current = false;
      }
    },
    [dispatch, isOpen, settleUnsaved],
  );

  // Закрытие окна: те же вопросы, только обо всех документах сразу.
  //
  // Вкладки при этом не закрываются по одной — окно уходит целиком, и
  // мелькать пустым листом перед этим незачем. Черновики удаляются явно и с
  // ожиданием: после `destroy()` процесс завершится, и отложенную очередь
  // удалений дослать будет уже некому.
  const settleRef = useRef(settleUnsaved);
  settleRef.current = settleUnsaved;

  useEffect(() => {
    let stop: (() => void) | undefined;
    let cancelled = false;

    void api
      .onWindowCloseRequested(async () => {
        if (closing.current) return false;
        closing.current = true;
        try {
          const ids = latest.current.documents.map((doc) => doc.id);
          if (!(await settleRef.current(ids, true))) return false;
          discard([...draftsOf(latest.current.documents)]);
          // Не дольше пары секунд: застрявшее удаление не должно держать окно
          // открытым. Что не успело, уберёт ядро на выходе или при запуске.
          await Promise.race([
            discarding.current,
            new Promise((resolve) => window.setTimeout(resolve, 2000)),
          ]);
          return true;
        } finally {
          closing.current = false;
        }
      })
      .then((unlisten) => {
        if (cancelled) unlisten();
        else stop = unlisten;
      });

    return () => {
      cancelled = true;
      stop?.();
    };
  }, [discard]);

  const value = useMemo<StoreValue>(
    () => ({
      ...state,
      active: state.documents.find((doc) => doc.id === state.activeId) ?? null,
      dispatch,
      openFiles,
      createDocument,
      closeDocument,
      closePrompt,
      externalPrompt,
      answerExternal,
      registerWriteBack,
      registerUnsaved,
      hasUnsaved,
      reload,
      notify,
      dismiss,
      runTask,
      setTool,
      sourceOf,
      editInPlace,
      undoEdit,
      redoEdit,
      saveDocument,
      saveDocumentAs,
    }),
    [
      state,
      dispatch,
      openFiles,
      createDocument,
      closeDocument,
      closePrompt,
      externalPrompt,
      answerExternal,
      registerWriteBack,
      registerUnsaved,
      hasUnsaved,
      reload,
      notify,
      dismiss,
      runTask,
      setTool,
      sourceOf,
      editInPlace,
      undoEdit,
      redoEdit,
      saveDocument,
      saveDocumentAs,
    ],
  );

  return <StoreContext.Provider value={value}>{children}</StoreContext.Provider>;
}

export function useStore(): StoreValue {
  const value = useContext(StoreContext);
  if (!value) {
    throw new Error('useStore используется вне StoreProvider');
  }
  return value;
}

/** Активный документ или исключение — для инструментов, которые без него бессмысленны. */
export function useActiveDocument(): OpenDocument | null {
  return useStore().active;
}
