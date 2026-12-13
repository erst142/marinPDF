/**
 * Разметка документа: подсветка, заметки, карандаш, фигуры, цензурирование.
 *
 * ## Разметка ложится в документ сама
 *
 * Кнопки «Применить» больше нет. Человек, который провёл маркером по строке,
 * считает работу сделанной — и просить его подтвердить это ещё одним нажатием
 * значит требовать ритуала на пустом месте. Поэтому штрих уходит в файл сам,
 * через полсекунды после того, как отпущена кнопка мыши.
 *
 * Задержка нужна: запись — это полная пересборка документа, и делать её на
 * каждое движение нельзя. Пауза копит штрихи и пишет их одной операцией, а
 * пока идёт запись, новые штрихи спокойно ложатся в очередь.
 *
 * ## Незаписанный штрих — тоже правка
 *
 * Пока пауза не истекла, штрих есть только на экране, и `dirty` документа о
 * нём не знает. Ctrl+W через долю секунды после штриха закрывал бы вкладку
 * молча, а Ctrl+S сохранял бы файл без него. Поэтому стор перед вопросом о
 * закрытии и перед сохранением просит дописать разметку сразу
 * (`registerWriteBack`) и ждёт конца записи.
 *
 * ## Почему записанное продолжает рисоваться поверх страницы
 *
 * Между «ядро записало файл» и «просмотрщик показал новую картинку страницы»
 * проходит несколько сотен миллисекунд. Если убрать штрих из наложения сразу,
 * он на это время исчезнет с экрана — и человек решит, что разметка потерялась.
 * Поэтому записанные элементы помечаются `applied` и продолжают рисоваться,
 * пока просмотрщик не сообщит, что новая картинка этой страницы готова
 * (`dropApplied`).
 *
 * Отмена при этом никуда не делась: непринятый штрих снимает список правок
 * здесь, а уже записанный — история документа в хранилище (`undoEdit`).
 *
 * ## Ластик снимает и записанное
 *
 * Раньше ластик умел только снять то, чего в файле ещё нет. Записанное он
 * игнорировал: элемент лежал в файле, а список разметки о нём забывал, —
 * стереть было нечем.
 *
 * Теперь у каждого записанного элемента есть метка в содержимом страницы
 * (`MPMark` в словаре потока). По ней поток находится и убирается из
 * `/Contents`, а исходное содержимое страницы остаётся на месте.
 *
 * Чтобы метка была, элемент пишется **отдельным потоком**: один поток на
 * все элементы страницы снять можно было бы только целиком.
 *
 * Записанные элементы не исчезают из списка — они помечаются `inImage` и
 * больше не рисуются поверх картинки (иначе подсветка легла бы на
 * подсветку и стала вдвое плотнее), но остаются в реестре, по которому
 * работает ластик.
 *
 * ## Снятие порциями
 *
 * Ластик идёт по странице и попадает на элементы подряд. Снятие каждого
 * отдельно — это пересборка документа, а их за минуту может быть десяток.
 * Поэтому заказанные метки копятся и снимаются разом, одной операцией.
 */

import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from 'react';

import * as api from '../api/client';
import type { MarkupMark, MarkupReport } from '../api/types';
import { useLang } from '../lang/react';
import { useStore, type WriteBack } from './store';

/**
 * Сколько ждать после последнего штриха, прежде чем писать в файл.
 *
 * Восемь десятых секунды — пауза, после которой человек считает жест
 * законченным. Меньше — и запись начнётся посреди серии штрихов, а каждая
 * запись пересобирает документ и перерисовывает видимые страницы; больше — и
 * появится ощущение, что программа задумалась.
 */
const AUTO_APPLY_DELAY = 800;

/** Точка в координатах страницы: пункты, начало — левый верхний угол. */
export interface MarkupPoint {
  x: number;
  y: number;
}

export interface MarkupRect {
  left: number;
  top: number;
  width: number;
  height: number;
}

export type MarkupKind =
  | 'highlight'
  | 'underline'
  | 'strikeout'
  | 'note'
  | 'ink'
  | 'redact'
  | 'rect'
  | 'ellipse';

export interface MarkupItem {
  id: string;
  kind: MarkupKind;
  page: number;
  /** Прямоугольники: подсветка, подчёркивание, цензурирование. */
  rects: MarkupRect[];
  /** Ломаные карандаша — по одной на каждое непрерывное движение. */
  strokes: MarkupPoint[][];
  color: string;
  /** Толщина линии карандаша в пунктах. */
  width: number;
  /** Цвет заливки фигуры; `transparent` — без заливки. */
  fill?: string;
  /** Текст заметки. */
  text?: string;
  fontSize?: number;
  /** Цвет букв заметки; `color` при этом — цвет подложки. */
  textColor?: string;
  /** Начертание заметки: `sans`, `serif-bold`, `mono-bold-italic` и прочие. */
  fontFamily?: string;
  /** Выравнивание строк заметки. */
  align?: 'left' | 'center' | 'right';
  /** Межстрочный интервал долями кегля. */
  lineHeight?: number;
  /**
   * Элемент уже записан в документ и держится на экране только до того, как
   * просмотрщик перерисует страницу.
   */
  applied?: boolean;
  /**
   * Картинка страницы уже показывает этот элемент — он лежит в файле.
   *
   * Сверху его рисовать нельзя: подсветка ляжет на подсветку и станет вдвое
   * плотнее. Но ластик по нему работать может — снять надо из файла.
   */
  inImage?: boolean;
  /**
   * Элемент заказан на снятие из файла, но файл ещё пересобирается.
   *
   * Пока идёт пересборка, элемент с экрана убран: он всё равно исчезнет из
   * картинки страницы. Если пересборка не удалась — элемент вернётся.
   */
  erasing?: boolean;
}

interface MarkupValue {
  items: MarkupItem[];
  canUndo: boolean;
  canRedo: boolean;
  /** Есть ли ещё не записанные элементы. */
  dirty: boolean;
  /** Идёт запись в документ. */
  applying: boolean;
  add: (item: Omit<MarkupItem, 'id'>) => void;
  remove: (id: string) => void;
  /** Убирает разметку, попавшую в точку, — это ластик. */
  eraseAt: (page: number, point: MarkupPoint) => boolean;
  undo: () => void;
  redo: () => void;
  clear: () => void;
  forPage: (page: number) => MarkupItem[];
  /**
   * Просмотрщик показал свежую картинку страницы — записанные элементы можно
   * снимать с наложения.
   */
  dropApplied: (page: number) => void;
}

const MarkupContext = createContext<MarkupValue | null>(null);

let counter = 0;

/** Разметка и её история — по документу. Ключ — идентификатор вкладки. */
type ItemsByDocument = Record<string, MarkupItem[]>;
type HistoryByDocument = Record<string, MarkupItem[][]>;

// Одни и те же пустые значения на все документы без разметки: новый литерал
// на каждый вызов менял бы ссылку и заставлял просмотрщик перерисовываться.
const NO_ITEMS: MarkupItem[] = [];
const NO_HISTORY: MarkupItem[][] = [];

export function MarkupProvider({ children }: { children: ReactNode }) {
  const { t } = useLang();
  // Разметка принадлежит документу, а не окну.
  //
  // Раньше список был один на всё приложение. Пользователь размечал договор,
  // переключался на соседнюю вкладку — и видел те же полосы поверх чужого
  // документа; «Применить» записывало их в тот файл, который оказался под
  // рукой. Ключ по идентификатору вкладки разводит документы окончательно:
  // ни показ, ни отмена, ни запись больше не пересекаются.
  const { activeId, documents, editInPlace, notify, registerWriteBack } = useStore();
  const scope = activeId ?? '';

  // Разметка «на сейчас», не дожидаясь перерисовки.
  //
  // Запись зовёт не только таймер, но и стор — перед вопросом о закрытии и
  // перед сохранением, — и две записи подряд случаются без рендера между
  // ними. `byDoc` из замыкания не знал бы, что первая уже пометила свои
  // элементы `applied`, и вторая положила бы те же штрихи в файл ещё раз.
  // Поэтому каждое изменение сначала правит ссылку, а React получает готовое.
  const latest = useRef<ItemsByDocument>({});
  const [byDoc, setByDocState] = useState<ItemsByDocument>({});
  const setByDoc = useCallback((change: (current: ItemsByDocument) => ItemsByDocument) => {
    const next = change(latest.current);
    if (next === latest.current) return;
    latest.current = next;
    setByDocState(next);
  }, []);
  const [pastByDoc, setPastByDoc] = useState<HistoryByDocument>({});
  const [futureByDoc, setFutureByDoc] = useState<HistoryByDocument>({});

  const items = byDoc[scope] ?? NO_ITEMS;
  const past = pastByDoc[scope] ?? NO_HISTORY;
  const future = futureByDoc[scope] ?? NO_HISTORY;

  // Закрытая вкладка уносит свою разметку с собой. Без этого карты росли бы
  // всё время работы: документ закрыт, а его штрихи всё ещё занимают память.
  useEffect(() => {
    const alive = new Set(documents.map((doc) => doc.id));
    const prune = <T,>(map: Record<string, T>): Record<string, T> | null => {
      const stale = Object.keys(map).filter((id) => !alive.has(id));
      if (stale.length === 0) return null;
      const next = { ...map };
      for (const id of stale) delete next[id];
      return next;
    };
    setByDoc((current) => prune(current) ?? current);
    setPastByDoc((current) => prune(current) ?? current);
    setFutureByDoc((current) => prune(current) ?? current);
  }, [documents, setByDoc]);

  const commit = useCallback(
    (next: MarkupItem[]) => {
      setPastByDoc((stacks) => ({
        ...stacks,
        [scope]: [...(stacks[scope] ?? NO_HISTORY), byDoc[scope] ?? NO_ITEMS].slice(-100),
      }));
      setFutureByDoc((stacks) => ({ ...stacks, [scope]: NO_HISTORY }));
      setByDoc((current) => ({ ...current, [scope]: next }));
    },
    [byDoc, scope, setByDoc],
  );

  const add = useCallback(
    (item: Omit<MarkupItem, 'id'>) => {
      commit([...items, { ...item, id: `markup-${++counter}` }]);
    },
    [commit, items],
  );

  const remove = useCallback(
    (id: string) => {
      commit(items.filter((item) => item.id !== id));
    },
    [commit, items],
  );

  const undo = useCallback(() => {
    if (past.length === 0) return;
    const previous = past[past.length - 1];
    setFutureByDoc((stacks) => ({ ...stacks, [scope]: [items, ...(stacks[scope] ?? NO_HISTORY)] }));
    setByDoc((current) => ({ ...current, [scope]: previous }));
    setPastByDoc((stacks) => ({ ...stacks, [scope]: past.slice(0, -1) }));
  }, [items, past, scope, setByDoc]);

  const redo = useCallback(() => {
    if (future.length === 0) return;
    const [next, ...rest] = future;
    setPastByDoc((stacks) => ({ ...stacks, [scope]: [...(stacks[scope] ?? NO_HISTORY), items] }));
    setByDoc((current) => ({ ...current, [scope]: next }));
    setFutureByDoc((stacks) => ({ ...stacks, [scope]: rest }));
  }, [future, items, scope, setByDoc]);

  const clear = useCallback(() => {
    setByDoc((current) => ({ ...current, [scope]: NO_ITEMS }));
    setPastByDoc((stacks) => ({ ...stacks, [scope]: NO_HISTORY }));
    setFutureByDoc((stacks) => ({ ...stacks, [scope]: NO_HISTORY }));
  }, [scope, setByDoc]);

  const forPage = useCallback(
    // Записанное в картинку (`inImage`) и заказанное на снятие (`erasing`)
    // поверх страницы не рисуются: первое уже в картинке, второе вот-вот
    // исчезнет из неё. Их геометрия нужна только ластику.
    (page: number) =>
      items.filter((item) => item.page === page && !item.inImage && !item.erasing),
    [items],
  );

  const dropApplied = useCallback(
    (page: number) => {
      // Записанное не исчезает из списка — из списка его ищет ластик.
      // Просто перестаёт рисоваться: картинка страницы уже показывает его.
      setByDoc((current) => {
        const list = current[scope] ?? NO_ITEMS;
        let changed = false;
        const next = list.map((item) => {
          if (item.applied && item.page === page && !item.inImage) {
            changed = true;
            return { ...item, inImage: true };
          }
          return item;
        });
        return changed ? { ...current, [scope]: next } : current;
      });
    },
    [scope, setByDoc],
  );

  // --- Запись в документ ------------------------------------------------

  // Какой документ пишется сейчас — для надписи на ленте.
  const [writing, setWriting] = useState<string | null>(null);

  // Записи идут по одной, очередью. Попросить запись могут разом таймер и
  // стор, а две пересборки одного файла наперегонки потеряли бы одну из
  // правок. Очередь заодно даёт стору дождаться и той записи, что уже идёт.
  const queue = useRef<Promise<unknown>>(Promise.resolve());

  /**
   * Ставит задачу в очередь пересборки.
   *
   * Очередь общая и для записи, и для снятия: обе операции переписывают
   * файл целиком, и две из них наперегонки потеряли бы одну правку.
   */
  const enqueue = useCallback(<T,>(task: () => Promise<T>): Promise<T> => {
    // Ошибка в предыдущей задаче не должна останавливать очередь.
    const run = queue.current.then(task, task);
    queue.current = run.then(
      () => undefined,
      () => undefined,
    );
    return run;
  }, []);

  // Документы — по ссылке: запись продолжается после `await`, а вкладку тем
  // временем могли закрыть.
  const documentsRef = useRef(documents);
  documentsRef.current = documents;

  const pending = useMemo(() => items.filter((item) => !item.applied), [items]);

  /** Дописывает разметку документа целиком; `false` — запись не удалась. */
  const write = useCallback(
    async (id: string): Promise<boolean> => {
      // По кругу, пока есть что писать: штрих, проведённый во время записи,
      // в неё не попал, а ждать его стор не станет.
      for (;;) {
        const unwritten = (latest.current[id] ?? NO_ITEMS).filter((item) => !item.applied);
        if (unwritten.length === 0) return true;
        const doc = documentsRef.current.find((item) => item.id === id);
        // Вкладку закрыли — её разметка ушла вместе с ней, писать некуда.
        if (!doc) return true;
        if (!doc.info) return false;

        const written = new Set(unwritten.map((item) => item.id));
        // Страницы, которых коснулась запись: перерисовывать нужно только их.
        //
        // Без этого кэш картинок сбрасывался целиком, и после каждого штриха
        // заново растеризовались все видимые страницы: фигура «долго
        // растрировалась» не потому, что писать было долго, а потому, что
        // пересчитывался весь документ.
        const touched = [...new Set(unwritten.map((item) => item.page))];
        const payload = unwritten.map((item) => ({
          // Идентификатор — метка записанного потока содержимого. По ней
          // элемент потом можно снять ластиком: поток с меткой отличается от
          // исходного содержимого страницы.
          id: item.id,
          kind: item.kind,
          page: item.page,
          rects: item.rects,
          strokes: item.strokes,
          color: item.color,
          width: item.width,
          fill: item.fill ?? null,
          text: item.text ?? null,
          fontSize: item.fontSize ?? null,
          textColor: item.textColor ?? null,
          fontFamily: item.fontFamily ?? null,
          align: item.align ?? null,
          lineHeight: item.lineHeight ?? null,
        }));

        let report: MarkupReport | null = null;
        let done = false;
        setWriting(id);
        try {
          done = await editInPlace(
            doc,
            t('editor.markup.title'),
            async (source, output) => {
              report = await api.applyMarkup(source, payload, output);
            },
            // Тихо: штрих кладётся в документ сам, и сообщение о ходе работы на
            // каждый из них превратило бы угол экрана в ленту новостей.
            { quiet: true, pages: touched },
          );
        } catch (error) {
          // Ошибку самой записи `editInPlace` показывает сам; сюда доходит
          // только отказ ещё до неё — например, не нашлось места под черновик.
          notify({ kind: 'error', title: t('editor.markup.failed.title'), detail: String(error) });
        } finally {
          setWriting(null);
        }
        if (!done) return false;

        // Кроме одного случая: плашка сняла аннотации. Заметка исчезает с
        // листа целиком, хотя замазали её край, — без объяснения это выглядит
        // как потеря чужой работы.
        const swept = report as MarkupReport | null;
        if (swept && (swept.annotationsRemoved > 0 || swept.fieldsRemoved > 0)) {
          const counts = [
            swept.annotationsRemoved > 0
              ? t('editor.markup.swept.annotations', { count: swept.annotationsRemoved })
              : '',
            swept.fieldsRemoved > 0
              ? t('editor.markup.swept.fields', { count: swept.fieldsRemoved })
              : '',
          ].filter(Boolean);
          notify({
            kind: 'success',
            title: t('editor.markup.swept.title'),
            detail: t('editor.markup.swept.detail', { counts: counts.join(', ') }),
          });
        }
        // Помечаем записанное, но с экрана не убираем: картинку страницы
        // просмотрщик перерисует не сразу, и штрих на это время мигнул бы.
        // Вкладку могли закрыть, пока шла запись, — тогда и помечать нечего.
        setByDoc((current) =>
          current[id]
            ? {
                ...current,
                [id]: current[id].map((item) =>
                  written.has(item.id) ? { ...item, applied: true } : item,
                ),
              }
            : current,
        );
        // Отменять записанное будет история документа, а не этот список.
        setPastByDoc((stacks) => (stacks[id] ? { ...stacks, [id]: NO_HISTORY } : stacks));
        setFutureByDoc((stacks) => (stacks[id] ? { ...stacks, [id]: NO_HISTORY } : stacks));
      }
    },
    [editInPlace, notify, setByDoc, t],
  );

  const writeRef = useRef(write);
  writeRef.current = write;

  // Одна и та же функция на всё время жизни: её держит стор, а таймер от неё
  // зависит и не должен перезапускаться на каждой перерисовке.
  const flush = useCallback<WriteBack>(
    (id) => enqueue(() => writeRef.current(id)).then(
      (ok) => ok,
      () => false,
    ),
    [enqueue],
  );

  // Стор зовёт запись сам, когда ждать паузы нельзя: перед вопросом о
  // закрытии и перед сохранением.
  useEffect(() => registerWriteBack(flush), [flush, registerWriteBack]);

  // Пишем, когда в разметке наступила пауза, — все вкладки, а не одну
  // активную. Штрих, брошенный на вкладке, с которой ушли раньше 0,8 с, иначе
  // висел бы незаписанным до возвращения на неё.
  //
  // Таймер зависит только от самих элементов: иначе каждая перерисовка окна
  // перезапускала бы отсчёт, и разметка не записалась бы никогда.
  useEffect(() => {
    const waiting = Object.keys(byDoc).filter((id) => byDoc[id].some((item) => !item.applied));
    if (waiting.length === 0) return;
    const timer = window.setTimeout(() => {
      for (const id of waiting) void flush(id);
    }, AUTO_APPLY_DELAY);
    return () => window.clearTimeout(timer);
  }, [byDoc, flush]);

  const applying = writing === scope;

  // --- Снятие записанного -------------------------------------------------

  /**
   * Сколько ждать, прежде чем снять накопленное.
   *
   * Ластик идёт по странице и попадает на элементы подряд. Ждать каждого
   * отдельно нельзя: снятие — это пересборка документа, а за проход по
   * странице их может быть десяток. Пауза копит метки и снимает их разом.
   */
  const ERASE_DELAY = 180;

  /** Метки, заказанные на снятие: документ и что в нём снять. */
  const pendingErase = useRef<{ docId: string; mark: MarkupMark }[]>([]);

  /**
   * Снимает накопленное из файла.
   *
   * Метки убирают потоки содержимого с меткой — исходное содержимое страницы
   * остаётся на месте. Цензурирование снять нельзя: текст под плашкой уже
   * удалён из документа, и вернуть его нечем.
   */
  const flushErase = useCallback(async () => {
    const requests = pendingErase.current;
    pendingErase.current = [];
    if (requests.length === 0) return;

    // Документы могли закрыться, а метки — остаться от прежней вкладки.
    const grouped = new Map<string, MarkupMark[]>();
    for (const request of requests) {
      const marks = grouped.get(request.docId) ?? [];
      marks.push(request.mark);
      grouped.set(request.docId, marks);
    }

    for (const [docId, marks] of grouped) {
      const doc = documentsRef.current.find((item) => item.id === docId);
      if (!doc) continue;
      const ids = new Set(marks.map((mark) => mark.id));
      // Снятые метки лежат на своих страницах: перерисовываются только они.
      const touched = [...new Set(marks.map((mark) => mark.page))];
      let done = false;
      try {
        done = await editInPlace(
          doc,
          t('editor.markup.remove.title'),
          async (source, output) => {
            await api.removeMarkup(source, marks, output);
          },
          // Тихо: снятие — это часть жеста ластика, а не отдельная команда.
          // Об ошибке `editInPlace` сообщает сам.
          { quiet: true, pages: touched },
        );
      } catch (error) {
        notify({
          kind: 'error',
          title: t('editor.markup.remove.failed.title'),
          detail: String(error),
        });
        done = false;
      }
      setByDoc((current) => {
        const list = current[docId];
        if (!list) return current;
        // Успех — элемента больше нет; отказ — элемент возвращается на экран.
        const next = done
          ? list.filter((item) => !ids.has(item.id))
          : list.map((item) => (ids.has(item.id) ? { ...item, erasing: false } : item));
        return next === list ? current : { ...current, [docId]: next };
      });
    }
  }, [editInPlace, notify, setByDoc, t]);

  const flushEraseRef = useRef(flushErase);
  flushEraseRef.current = flushErase;

  /** Таймер накопления меток: снимаем, когда ластик замолчал. */
  const eraseTimer = useRef<number | null>(null);

  const scheduleErase = useCallback(() => {
    if (eraseTimer.current !== null) window.clearTimeout(eraseTimer.current);
    eraseTimer.current = window.setTimeout(() => {
      eraseTimer.current = null;
      void enqueue(() => flushEraseRef.current());
    }, ERASE_DELAY);
  }, [enqueue]);

  const eraseAt = useCallback(
    (page: number, point: MarkupPoint) => {
      // Список берём из `latest`: ластик зовётся на каждое движение мыши, а
      // `items` из рендера может отставать на кадр — и один элемент снялся бы
      // дважды.
      const list = latest.current[scope] ?? NO_ITEMS;
      const hit = list.findLast((item) => item.page === page && !item.erasing && touches(item, point));
      if (!hit) return false;

      if (hit.applied) {
        // Записано — снять надо из файла. Пока файл пересобирается, элемент с
        // экрана убран: он всё равно исчезнет из картинки страницы.
        setByDoc((current) => {
          const items = current[scope];
          if (!items) return current;
          return {
            ...current,
            [scope]: items.map((item) =>
              item.id === hit.id ? { ...item, erasing: true } : item,
            ),
          };
        });
        pendingErase.current.push({ docId: scope, mark: { page: hit.page, id: hit.id } });
        scheduleErase();
        return true;
      }

      // Ещё не записано — снимаем из списка, файл не трогаем.
      commit(list.filter((item) => item.id !== hit.id));
      return true;
    },
    [commit, scheduleErase, scope, setByDoc],
  );

  const value = useMemo<MarkupValue>(
    () => ({
      items,
      canUndo: past.length > 0,
      canRedo: future.length > 0,
      dirty: pending.length > 0,
      applying,
      add,
      remove,
      eraseAt,
      undo,
      redo,
      clear,
      forPage,
      dropApplied,
    }),
    [
      items,
      pending.length,
      applying,
      past.length,
      future.length,
      add,
      remove,
      eraseAt,
      undo,
      redo,
      clear,
      forPage,
      dropApplied,
    ],
  );

  return <MarkupContext.Provider value={value}>{children}</MarkupContext.Provider>;
}

/** Попала ли точка в разметку. Для карандаша — рядом с любым отрезком. */
function touches(item: MarkupItem, point: MarkupPoint): boolean {
  for (const rect of item.rects) {
    // Круг занимает не всю рамку: по её углам его нет, и ластик там
    // промахнулся бы по пустому месту.
    if (item.kind === 'ellipse') {
      const radiusX = rect.width / 2;
      const radiusY = rect.height / 2;
      if (radiusX <= 0 || radiusY <= 0) continue;
      const dx = (point.x - rect.left - radiusX) / radiusX;
      const dy = (point.y - rect.top - radiusY) / radiusY;
      if (dx * dx + dy * dy <= 1) return true;
      continue;
    }
    if (
      point.x >= rect.left &&
      point.x <= rect.left + rect.width &&
      point.y >= rect.top &&
      point.y <= rect.top + rect.height
    ) {
      return true;
    }
  }
  const tolerance = Math.max(item.width, 4);
  for (const stroke of item.strokes) {
    for (const node of stroke) {
      if (Math.abs(node.x - point.x) <= tolerance && Math.abs(node.y - point.y) <= tolerance) {
        return true;
      }
    }
  }
  return false;
}

export function useMarkup(): MarkupValue {
  const value = useContext(MarkupContext);
  if (!value) {
    throw new Error('useMarkup используется вне MarkupProvider');
  }
  return value;
}
