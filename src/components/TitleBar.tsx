/**
 * Строка заголовка: перетаскивание окна, панель быстрого доступа и поиск.
 *
 * Системную рамку Windows мы отключили (`decorations: false` в
 * tauri.conf.json), поэтому окно двигается и управляется отсюда:
 *  — перетаскивание висит на пустых участках через `data-tauri-drag-region`
 *    (без него окно нельзя сдвинуть мышью);
 *  — три кнопки справа дёргают оконный API Tauri v2.
 *
 * Кнопкам нужны права `core:window:allow-minimize|maximize|unmaximize|close`
 * в capabilities — иначе вызовы молча отклоняются.
 *
 * «Отменить» и «Вернуть» относятся к разметке, а не к операциям над файлом:
 * сжатие, шифрование и прочее создают новый файл и оригинал не трогают —
 * отменять там нечего. А вот вернуть последний штрих маркера нужно постоянно.
 */

import clsx from 'clsx';
import {
  AlertTriangle,
  ChevronDown,
  ChevronUp,
  Copy,
  FilePlus2,
  FileText,
  FolderOpen,
  Minus,
  Printer,
  Redo2,
  Save,
  SaveAll,
  Search,
  Share2,
  Square,
  Undo2,
  X,
} from 'lucide-react';
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
} from 'react';
import { createPortal } from 'react-dom';
import { getCurrentWindow, type Window } from '@tauri-apps/api/window';

import * as api from '../api/client';
import { isDesktop } from '../api/client';
import { isTypingTarget, letterOf } from '../app/hotkeys';
import { useMarkup } from '../app/markup';
import { readRecentFiles, type RecentFile } from '../app/recent';
import { useStore, type OpenDocument } from '../app/store';
import { useView } from '../app/view';
import { useLang } from '../lang/react';
import { PrintDialog } from './PrintDialog';
import { Badge, Spinner, Tooltip, isComposingEvent } from './ui';

/** Ссылка на текущее окно: getCurrentWindow трогает Tauri-глобали, поэтому в
 *  браузере не зовём его вовсе. */
function currentWindow(): Window | null {
  return isDesktop() ? getCurrentWindow() : null;
}

function QuickButton({
  icon: Icon,
  label,
  onClick,
  disabled,
  busy,
  marked,
}: {
  icon: typeof Save;
  label: string;
  onClick: () => void;
  disabled?: boolean;
  busy?: boolean;
  /** Точка-напоминание: есть что сохранять. */
  marked?: boolean;
}) {
  return (
    <Tooltip label={label}>
      <button
        type="button"
        aria-label={label}
        onClick={onClick}
        disabled={disabled}
        className={clsx(
          'relative flex h-7 w-7 items-center justify-center rounded-md transition-colors',
          disabled
            ? 'cursor-not-allowed text-disabled'
            : marked
              ? 'text-warning-fg hover:bg-panel'
              : 'text-secondary hover:bg-panel hover:text-primary',
        )}
      >
        {busy ? <Spinner className="h-3.5 w-3.5" /> : <Icon className="h-4 w-4" />}
        {marked && !busy && (
          <span className="absolute right-1 top-1 h-1.5 w-1.5 rounded-full bg-warning" />
        )}
      </button>
    </Tooltip>
  );
}

// ---------------------------------------------------------------------------
// Поиск по документу
// ---------------------------------------------------------------------------

/**
 * Задержка перед живым поиском, в миллисекундах.
 *
 * Как в браузерах: запрос ищется сам, пока человек печатает, но не на каждую
 * букву — иначе на длинном документе каждый шаг стоил бы целого прохода по
 * книге. Столько же ждут и Яндекс с Хромом.
 */
const SEARCH_DELAY = 180;

/**
 * Номер сообщения об обрезанном списке совпадений.
 *
 * Постоянный: повторный поиск обновляет сообщение, а не собирает стопку
 * одинаковых.
 */
const TRUNCATED_NOTICE = 'search-truncated';

/**
 * Поиск по документу.
 *
 * Живой: находки появляются сами, пока запрос набирают. Enter — к следующему
 * совпадению, Shift+Enter — к предыдущему. Переход ведёт **к самому месту**:
 * рамка найденного известна, поэтому просмотрщик показывает строку, а не верх
 * страницы.
 */
function DocumentSearch() {
  const { active, notify, dismiss } = useStore();
  const { t } = useLang();
  const {
    search,
    setSearch,
    searchHits,
    setSearchHits,
    searchCursor,
    setSearchCursor,
    requestScroll,
  } = useView();
  const [busy, setBusy] = useState(false);
  /** Поиск отработал и ничего не нашёл — показываем это. */
  const [empty, setEmpty] = useState(false);
  const input = useRef<HTMLInputElement>(null);
  /**
   * Номер последнего запроса — поколение поиска.
   *
   * Ответы приходят не по порядку: человек печатает, а ядро отвечает когда
   * закончит. Старый ответ не должен затирать новый, поэтому сверяемся с
   * номером.
   *
   * Номер растёт синхронно, в эффекте, — до запуска таймера: пока ждёт
   * задержка, документ могут сменить, и ответ по старому документу должен
   * быть отброшен. Ждать инкремента до самого запроса нельзя — запоздавший
   * ответ успел бы записать находки чужого документа.
   */
  const request = useRef(0);

  // Ctrl+F ставит курсор в поле — привычка, которой ждут от любого
  // просмотрщика. Ctrl+H в Word — «Заменить»; замены по документу у нас нет,
  // и сочетание ведёт туда же, куда и поиск, а не в никуда.
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      const letter = letterOf(event);
      if ((event.ctrlKey || event.metaKey) && !event.altKey && !event.shiftKey && (letter === 'f' || letter === 'h')) {
        event.preventDefault();
        input.current?.focus();
        input.current?.select();
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, []);

  // Смена документа обнуляет прошлый результат — иначе номера страниц
  // указывали бы в пустоту.
  useEffect(() => {
    setSearchHits([]);
    setSearchCursor(-1);
    setEmpty(false);
    // Документ сменился — сообщение прежнего поиска больше не про то, что
    // человек видит.
    dismiss(TRUNCATED_NOTICE);
  }, [active?.id, setSearchHits, setSearchCursor, dismiss]);

  /**
   * Сам поиск.
   *
   * Идёт на потоке отрисовки, где документ уже открыт, и отдаёт рамки
   * найденного: подсветка ложится на буквы, а переход знает, где именно
   * напечатано.
   *
   * Ядро отдаёт находки порциями: сначала те, что на первых страницах, и
   * дальше — по мере просмотра документа. Поэтому запрос повторяется с тем же
   * номером поиска, пока тот не дойдёт до конца. Так человек видит первые
   * совпадения сразу, а не после того, как просмотрится вся книга.
   */
  const run = useCallback(
    async (query: string, id: number) => {
      const token = active?.pageToken;
      if (!token || !query) return;
      // Пока запрос ждал задержки, он мог устареть: человек напечатал новое
      // или сменил документ. Отвечать тогда не на что.
      if (id !== request.current) return;
      setBusy(true);
      // Начался новый поиск — сообщение прежнего об обрезанном списке снимаем:
      // оно относилось к тому запросу, а не к этому.
      dismiss(TRUNCATED_NOTICE);
      let join: number | undefined;
      try {
        for (;;) {
          const result = await api.searchDocument(token, query, join);
          // Ответ устарел: человек напечатал новое или сменил документ.
          if (id !== request.current) return;
          setSearchHits(result.hits);
          setEmpty(result.hits.length === 0);
          if (result.done) {
            // Список совпадений обрезан: ядро отдаёт не больше пяти тысяч
            // находок, и молча обрезать нельзя — человек должен знать, что
            // показан не весь документ. Тот же механизм, что у соседнего
            // сообщения о неудачном поиске.
            if (result.truncated) {
              notify({
                kind: 'warning',
                id: TRUNCATED_NOTICE,
                title: t('shell.titleBar.search.truncatedTitle'),
                detail: t('shell.titleBar.search.truncatedDetail', { total: result.total }),
              });
            }
            break;
          }
          join = result.id;
        }
      } catch (error) {
        if (id !== request.current) return;
        setSearchHits([]);
        setEmpty(false);
        notify({
          kind: 'error',
          title: t('shell.titleBar.search.failedTitle'),
          detail: error instanceof Error ? error.message : t('shell.titleBar.search.noResponse'),
        });
      } finally {
        if (id === request.current) setBusy(false);
      }
    },
    [active?.pageToken, dismiss, setSearchHits, notify, t],
  );

  // Живой поиск: запрос меняется — ищем сами.
  useEffect(() => {
    const query = search.trim();
    // Поколение растёт здесь, синхронно: ответ по старому документу должен
    // быть отброшен проверкой `id === request.current` даже если придёт в эти
    // 180 мс, пока таймер ждёт.
    const id = ++request.current;
    if (!query) {
      // Прежний ответ больше не нужен: он относится к старому запросу.
      setSearchHits([]);
      setSearchCursor(-1);
      setEmpty(false);
      // Запрос сброшен — сообщение об обрезанном списке тоже отменяется.
      dismiss(TRUNCATED_NOTICE);
      setBusy(false);
      // Поиск в ядре останавливаем: документ дочитывать впустую незачем, а он
      // идёт на потоке отрисовки и мешает рисовать страницы.
      const token = active?.pageToken;
      if (token) void api.searchDocument(token, '').catch(() => undefined);
      return;
    }
    // Находки прежнего запроса снимаем сразу: подсветка старого слова под
    // новым запросом сбивает с толку.
    setSearchHits([]);
    setSearchCursor(-1);
    setEmpty(false);
    const timer = window.setTimeout(() => void run(query, id), SEARCH_DELAY);
    return () => window.clearTimeout(timer);
  }, [search, run, dismiss, setSearchHits, setSearchCursor, active?.pageToken]);

  /**
   * Переход к совпадению.
   *
   * `delta` — вперёд или назад. Пока совпадение ни одно не показывали, шаг
   * вперёд ведёт к первому, а назад — к последнему: так ведут себя все
   * просмотрщики.
   */
  const step = useCallback(
    (delta: number) => {
      if (searchHits.length === 0) return;
      const next =
        searchCursor < 0
          ? delta > 0
            ? 0
            : searchHits.length - 1
          : (searchCursor + delta + searchHits.length) % searchHits.length;
      setSearchCursor(next);
      const hit = searchHits[next];
      // Переход — к самому месту: рамка знает, где напечатано, поэтому
      // просмотрщик показывает строку, а не верх страницы.
      requestScroll(hit.page, hit.rects[0]?.top);
    },
    [searchHits, searchCursor, setSearchCursor, requestScroll],
  );

  const total = searchHits.length;

  return (
    <div className="flex h-6 items-center gap-1 rounded-md border border-line bg-base px-2 focus-within:border-line-strong">
      <Search className="h-3.5 w-3.5 shrink-0 text-faint" />
      {/* Подсказка — только по наведению: по фокусу она висела бы над полем,
          пока человек печатает. */}
      <Tooltip
        focus={false}
        wrap
        className="h-full"
        label={t('shell.titleBar.search.hint')}
      >
        <input
          ref={input}
          value={search}
          onChange={(event) => setSearch(event.target.value)}
          onKeyDown={(event) => {
            // IME: Enter во время набора подтверждает кандидата, а не
            // переходит к следующему совпадению.
            if (event.key === 'Enter' && !isComposingEvent(event.nativeEvent)) {
              event.preventDefault();
              // Находок ещё нет — ищем сейчас, не дожидаясь задержки.
              if (total > 0) step(event.shiftKey ? -1 : 1);
              else {
                // Ищем сразу, не дожидаясь задержки: поколение растёт здесь,
                // и отложенный запрос по этой же строке запускаться уже не
                // должен.
                void run(search.trim(), ++request.current);
              }
            }
            if (event.key === 'Escape') {
              setSearch('');
              setSearchHits([]);
              setSearchCursor(-1);
              setEmpty(false);
              input.current?.blur();
            }
          }}
          placeholder={t('shell.titleBar.search.placeholder')}
          disabled={!active}
          className="h-full w-48 bg-transparent text-[11px] text-primary outline-none placeholder:text-faint disabled:cursor-not-allowed"
        />
      </Tooltip>
      {busy && <Spinner className="h-3.5 w-3.5 shrink-0" />}
      {!busy && empty && (
        <span className="shrink-0 whitespace-nowrap text-[10px] text-faint">{t('shell.titleBar.search.notFound')}</span>
      )}
      {/* Счётчик виден и во время поиска: находки приходят порциями, и человек
          видит, сколько их уже нашлось. */}
      {total > 0 && (
        <>
          <span className="shrink-0 whitespace-nowrap text-[10px] tabular-nums text-muted">
            {searchCursor >= 0 ? `${searchCursor + 1} / ${total}` : total}
          </span>
          <Tooltip label={t('shell.titleBar.search.previous')} className="shrink-0">
            <button
              type="button"
              aria-label={t('shell.titleBar.search.previous')}
              onClick={() => step(-1)}
              className="flex h-4 w-4 shrink-0 items-center justify-center rounded text-faint transition-colors hover:bg-panel hover:text-primary"
            >
              <ChevronUp className="h-3 w-3" />
            </button>
          </Tooltip>
          <Tooltip label={t('shell.titleBar.search.next')} className="shrink-0">
            <button
              type="button"
              aria-label={t('shell.titleBar.search.next')}
              onClick={() => step(1)}
              className="flex h-4 w-4 shrink-0 items-center justify-center rounded text-faint transition-colors hover:bg-panel hover:text-primary"
            >
              <ChevronDown className="h-3 w-3" />
            </button>
          </Tooltip>
        </>
      )}
    </div>
  );
}

/**
 * Значок документа: загрузка, ошибка или сам файл.
 *
 * Один на вкладку и на пункт списка — иначе в двух местах документ выглядел
 * бы по-разному.
 */
function DocumentMark({ doc, active }: { doc: OpenDocument; active?: boolean }) {
  if (doc.loading) return <Spinner className="h-3.5 w-3.5 shrink-0" />;
  if (doc.error) return <AlertTriangle className="h-3.5 w-3.5 shrink-0 text-danger-fg" />;
  return <FileText className={clsx('h-3.5 w-3.5 shrink-0', active ? 'text-accent-soft-fg' : 'text-faint')} />;
}

/**
 * Вкладки открытых документов — в строке заголовка.
 *
 * Раньше они стояли отдельной полосой под лентой: окно занимало четыре
 * полосы, а имя файла дублировалось и там, и там. Теперь вкладки живут
 * рядом с именем документа — как в Word, — и лишняя полоса исчезла.
 *
 * Полоса занимает **всю** свободную ширину заголовка. Раньше она брала
 * три четверти, а четверть отдавала зоне перетаскивания окна: вкладки
 * обрывались на середине экрана, а справа лежало пустое место. Теперь
 * свободное место отдано вкладкам, а окно по-прежнему можно перетащить —
 * за пустое место *внутри* самой полосы.
 */
function DocumentTabs() {
  const { documents, activeId, dispatch, closeDocument } = useStore();
  const { t } = useLang();
  const strip = useRef<HTMLDivElement>(null);

  // Стрелки переводят фокус на соседнюю вкладку и сразу открывают документ —
  // так ведут себя вкладки в браузере и в Word. Home и End — к краям.
  const onKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    const tabs = Array.from(strip.current?.querySelectorAll<HTMLElement>('[role="tab"]') ?? []);
    const at = tabs.indexOf(document.activeElement as HTMLElement);
    if (at === -1 || tabs.length === 0) return;
    const last = tabs.length - 1;
    const next =
      event.key === 'ArrowRight'
        ? (at + 1) % tabs.length
        : event.key === 'ArrowLeft'
          ? (at - 1 + tabs.length) % tabs.length
          : event.key === 'Home'
            ? 0
            : event.key === 'End'
              ? last
              : -1;
    if (next < 0) return;
    event.preventDefault();
    tabs[next].focus();
    dispatch({ type: 'activate', id: documents[next].id });
  };

  return (
    <div
      ref={strip}
      onKeyDown={onKeyDown}
      {...(documents.length > 0 ? { role: 'tablist', 'aria-label': t('shell.titleBar.tabs.label') } : {})}
      // Полоса — зона перетаскивания окна. Атрибут без значения тянет окно
      // только за саму полосу, а не за её содержимое: вкладки внутри помечены
      // ролью `tab`, и по ним окно не поедет.
      data-tauri-drag-region
      className="flex min-w-0 flex-1 items-center gap-1 overflow-x-auto [scrollbar-width:none] [&::-webkit-scrollbar]:hidden"
    >
      {documents.map((doc) => {
        const isActive = doc.id === activeId;
        return (
          <div
            key={doc.id}
            role="tab"
            aria-selected={isActive}
            // Имя вкладки — имя файла; крестик внутри со своей подписью в имя
            // не попадает. О правках сообщаем здесь же: точку человек видит, а
            // программа чтения — нет.
            aria-label={
              doc.dirty || doc.temporary
                ? t('shell.titleBar.tabs.dirtyLabel', { name: doc.name })
                : doc.name
            }
            // Фокус держится на одной вкладке — активной; остальные достижимы
            // стрелками. Так Tab не застревает в полосе вкладок.
            tabIndex={isActive ? 0 : -1}
            onClick={() => dispatch({ type: 'activate', id: doc.id })}
            onKeyDown={(event) => {
              // Клавиши крестика внутри вкладки к самой вкладке не относятся.
              if (event.target !== event.currentTarget) return;
              if (event.key === 'Enter' || event.key === ' ') {
                event.preventDefault();
                dispatch({ type: 'activate', id: doc.id });
              }
            }}
            className={clsx(
              'group flex min-w-0 max-w-[180px] shrink-0 cursor-pointer items-center gap-1.5 rounded-md px-2 py-1 text-xs transition-colors',
              isActive
                ? 'bg-panel text-primary'
                : 'text-muted hover:bg-panel/70 hover:text-primary',
            )}
          >
            <DocumentMark doc={doc} active={isActive} />
            {/* Имя сокращается многоточием, а целиком — в подсказке, вместе с
                путём и состоянием. Системный `title` отсюда убран: своя
                подсказка держит тон окна и не наезжает на соседнюю. */}
            <Tooltip
              wrap
              className="min-w-0 flex-1"
              label={
                <>
                  <span className="block font-medium text-primary">{doc.name}</span>
                  <span className="block break-all text-faint">{doc.originalPath}</span>
                  {doc.loading && (
                    <span className="block text-muted">{t('shell.titleBar.tabs.opening')}</span>
                  )}
                  {doc.error && <span className="block text-danger-fg">{doc.error}</span>}
                </>
              }
            >
              <span className="block min-w-0 truncate font-medium">{doc.name}</span>
            </Tooltip>
            {/* Точка правок — та же условность, что во всех редакторах:
                на диске лежит не то, что на экране. У документа из временной
                папки на диске человека нет вовсе ничего — точка та же. */}
            {(doc.dirty || doc.temporary) && (
              <Tooltip
                label={
                  doc.temporary
                    ? t('shell.titleBar.tabs.temporaryHint')
                    : t('shell.titleBar.tabs.dirtyHint')
                }
              >
                <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-warning" />
              </Tooltip>
            )}
            {doc.converted && (
              <Tooltip
                wrap
                className="shrink-0"
                label={t('shell.titleBar.tabs.convertedHint')}
              >
                <Badge tone="blue">{t('shell.titleBar.tabs.convertedBadge')}</Badge>
              </Tooltip>
            )}
            <Tooltip
              label={isActive ? t('shell.titleBar.tabs.closeActive') : t('shell.titleBar.tabs.close')}
              className="shrink-0"
            >
              <button
                type="button"
                aria-label={t('shell.titleBar.tabs.close')}
                onClick={(event) => {
                  event.stopPropagation();
                  void closeDocument(doc.id);
                }}
                className={clsx(
                  // Не `transition-all`: тот цепляет и раскладку, а здесь двигается
                  // только цвет и прозрачность крестика.
                  'shrink-0 rounded p-0.5 transition-[color,background-color,opacity] hover:bg-raised hover:text-primary',
                  isActive ? 'text-secondary' : 'text-faint opacity-0 group-hover:opacity-100',
                )}
              >
                <X className="h-3.5 w-3.5" />
              </button>
            </Tooltip>
          </div>
        );
      })}
    </div>
  );
}

/**
 * Кнопка справа от вкладок: список всех открытых документов.
 *
 * Вкладки в заголовке — не единственный способ дойти до документа: их
 * бывает много, в строку они не помещаются, а имя файла обрезается. Список
 * под кнопкой показывает документы целиком — с путём, точкой правок и
 * крестиком закрытия.
 *
 * Список живёт в портале: строка заголовка — узкая полоса, и всплывачка
 * внутри неё обрезалась бы соседями.
 */
function DocumentListButton({ onOpen }: { onOpen: () => void }) {
  const { documents, activeId, dispatch, closeDocument, openFiles } = useStore();
  const { t } = useLang();
  const [open, setOpen] = useState(false);
  const [place, setPlace] = useState<{ left: number; top: number } | null>(null);
  const button = useRef<HTMLButtonElement>(null);
  const list = useRef<HTMLDivElement>(null);
  // Недавние файлы: до стартового экрана с ними не добраться, когда открыт
  // документ, — а список открытых документов про них не говорит.
  const [recent, setRecent] = useState<RecentFile[]>([]);

  // Список меняется, когда файлы открывают и закрывают, — поэтому он и
  // перечитывается, а не берётся один раз при монтаже.
  useEffect(() => {
    setRecent(
      readRecentFiles().filter((file) => !documents.some((doc) => doc.originalPath === file.path)),
    );
  }, [documents]);

  // Правый край списка — по правому краю кнопки: список не должен наезжать
  // на поле поиска, а левым упираться в край окна.
  useLayoutEffect(() => {
    if (!open) return;
    const element = list.current;
    const anchor = button.current;
    if (!element || !anchor) return;
    const width = element.offsetWidth;
    const rect = anchor.getBoundingClientRect();
    const left = Math.max(8, Math.min(rect.right - width, window.innerWidth - width - 8));
    setPlace({ left, top: rect.bottom + 4 });
  }, [open]);

  // Закрывается по щелчку мимо и по Escape.
  useEffect(() => {
    if (!open) return;
    const onDown = (event: PointerEvent) => {
      const target = event.target as Node;
      if (!list.current?.contains(target) && !button.current?.contains(target)) setOpen(false);
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'Escape') setOpen(false);
    };
    window.addEventListener('pointerdown', onDown, true);
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('pointerdown', onDown, true);
      window.removeEventListener('keydown', onKey);
    };
  }, [open]);

  // Стрелки ходят по списку, как по любому меню.
  const onListKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    if (event.key !== 'ArrowDown' && event.key !== 'ArrowUp') return;
    const rows = Array.from(list.current?.querySelectorAll<HTMLElement>('[data-doc-row]') ?? []);
    if (rows.length === 0) return;
    event.preventDefault();
    const at = rows.indexOf(document.activeElement as HTMLElement);
    const step = event.key === 'ArrowDown' ? 1 : -1;
    rows[(at + step + rows.length) % rows.length]?.focus();
  };

  return (
    <>
      <Tooltip label={t('shell.titleBar.list.tooltip')} className="shrink-0">
        <button
          ref={button}
          type="button"
          aria-label={t('shell.titleBar.list.buttonLabel')}
          aria-haspopup="menu"
          aria-expanded={open}
          disabled={documents.length === 0 && recent.length === 0}
          onClick={() => setOpen((value) => !value)}
          className="flex h-7 w-7 shrink-0 items-center justify-center rounded-md text-secondary transition-colors hover:bg-panel hover:text-primary disabled:cursor-not-allowed disabled:text-disabled"
        >
          <ChevronDown className="h-4 w-4" />
        </button>
      </Tooltip>

      {open &&
        createPortal(
          <div
            ref={list}
            role="menu"
            aria-label={t('shell.titleBar.list.menuLabel')}
            data-floating-list=""
            onKeyDown={onListKeyDown}
            style={{ left: place?.left ?? 0, top: place?.top ?? 0 }}
            className="mp-anim-fade fixed z-[100] max-h-[70vh] w-[300px] max-w-[calc(100vw-16px)] overflow-y-auto overscroll-contain rounded-lg border border-line-mid bg-base py-1 shadow-2xl"
          >
            {documents.map((doc) => {
              const isActive = doc.id === activeId;
              return (
                <div
                  key={doc.id}
                  data-doc-row=""
                  role="menuitem"
                  tabIndex={0}
                  onClick={() => {
                    dispatch({ type: 'activate', id: doc.id });
                    setOpen(false);
                  }}
                  onKeyDown={(event) => {
                    if (event.key === 'Enter' || event.key === ' ') {
                      event.preventDefault();
                      dispatch({ type: 'activate', id: doc.id });
                      setOpen(false);
                    }
                  }}
                  className={clsx(
                    'group flex cursor-pointer items-center gap-2 px-3 py-1.5 text-xs transition-colors',
                    isActive ? 'bg-panel text-primary' : 'text-secondary hover:bg-panel',
                  )}
                >
                  <DocumentMark doc={doc} active={isActive} />
                  <span className="min-w-0 flex-1">
                    <span
                      className={clsx('block truncate font-medium', isActive && 'text-accent-soft-fg')}
                      title={doc.name}
                    >
                      {doc.name}
                    </span>
                    <span className="block truncate text-[10px] text-faint" title={doc.originalPath}>
                      {doc.originalPath}
                    </span>
                  </span>
                  {(doc.dirty || doc.temporary) && (
                    <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-warning" />
                  )}
                  <button
                    type="button"
                    aria-label={t('shell.titleBar.list.closeWithName', { name: doc.name })}
                    onClick={(event) => {
                      event.stopPropagation();
                      void closeDocument(doc.id);
                    }}
                    className="shrink-0 rounded p-0.5 text-faint opacity-0 transition-opacity hover:bg-raised hover:text-primary focus-visible:opacity-100 group-hover:opacity-100"
                  >
                    <X className="h-3.5 w-3.5" />
                  </button>
                </div>
              );
            })}
            {recent.length > 0 && (
              <>
                <div className="my-1 h-px bg-panel" />
                <p className="px-3 pb-1 text-[10px] font-semibold uppercase tracking-wide text-faint">
                  {t('shell.titleBar.list.recent')}
                </p>
                {recent.map((file) => (
                  <div
                    key={file.path}
                    data-doc-row=""
                    role="menuitem"
                    tabIndex={0}
                    onClick={() => {
                      setOpen(false);
                      void openFiles([file.path]);
                    }}
                    onKeyDown={(event) => {
                      if (event.key === 'Enter' || event.key === ' ') {
                        event.preventDefault();
                        setOpen(false);
                        void openFiles([file.path]);
                      }
                    }}
                    className="flex cursor-pointer items-center gap-2 px-3 py-1.5 text-xs text-secondary hover:bg-panel hover:text-primary"
                  >
                    <FileText className="h-3.5 w-3.5 shrink-0 text-faint" />
                    <span className="min-w-0 flex-1 truncate" title={file.path}>
                      {file.name}
                    </span>
                  </div>
                ))}
              </>
            )}
            <div className="my-1 h-px bg-panel" />
            <button
              type="button"
              role="menuitem"
              onClick={() => {
                setOpen(false);
                onOpen();
              }}
              className="flex w-full items-center gap-2.5 px-3 py-1.5 text-left text-xs text-primary transition-colors hover:bg-panel"
            >
              <FolderOpen className="h-3.5 w-3.5 shrink-0" />
              <span className="flex-1">{t('shell.titleBar.list.open')}</span>
              <kbd className="shrink-0 text-[10px] text-faint">Ctrl+O</kbd>
            </button>
          </div>,
          document.body,
        )}
    </>
  );
}

// ---------------------------------------------------------------------------

export function TitleBar() {
  const [win] = useState<Window | null>(() => currentWindow());
  const [maximized, setMaximized] = useState(false);
  const [printOpen, setPrintOpen] = useState(false);
  const [sharing, setSharing] = useState(false);
  const { t } = useLang();
  const {
    active,
    documents,
    dispatch,
    closeDocument,
    openFiles,
    createDocument,
    notify,
    saveDocument,
    saveDocumentAs,
    undoEdit,
    redoEdit,
    hasUnsaved,
  } = useStore();
  const markup = useMarkup();

  // Отмена работает на двух уровнях, и порядок здесь важен.
  //
  // Разметка ложится в документ сама, через полсекунды после штриха. Пока она
  // не записана, отменяет её список разметки; после записи отменять нужно уже
  // правку файла — шаг назад по истории документа. Свежее отменяется первым,
  // иначе Ctrl+Z вёл бы себя непредсказуемо: то снимал штрих, то откатывал
  // целую операцию.
  const canUndo = markup.canUndo || Boolean(active?.history?.length);
  const canRedo = markup.canRedo || Boolean(active?.future?.length);

  const undo = async () => {
    if (markup.canUndo) {
      markup.undo();
      return;
    }
    if (active) await undoEdit(active);
  };

  const redo = async () => {
    if (markup.canRedo) {
      markup.redo();
      return;
    }
    if (active) await redoEdit(active);
  };

  // Следим за состоянием «развёрнуто», чтобы менять иконку и не путать
  // пользователя. onResized ловит и системные изменения (Win+стрелки, aero-snap).
  useEffect(() => {
    if (!win) return;
    let unlisten: (() => void) | undefined;

    void win.isMaximized().then(setMaximized).catch(() => undefined);
    win
      .onResized(() => {
        void win.isMaximized().then(setMaximized).catch(() => undefined);
      })
      .then((stop) => {
        unlisten = stop;
      })
      .catch(() => undefined);

    return () => unlisten?.();
  }, [win]);

  // Файловые сочетания Word: Ctrl+Z, Ctrl+Y, Ctrl+S, F12, Ctrl+O, Ctrl+W,
  // Ctrl+Tab — и без нажатия кнопок.
  useEffect(() => {
    const cycle = (step: number) => {
      if (documents.length < 2) return;
      const at = documents.findIndex((doc) => doc.id === active?.id);
      const next = documents[(at + step + documents.length) % documents.length];
      dispatch({ type: 'activate', id: next.id });
    };
    const onKey = (event: KeyboardEvent) => {
      const ctrl = event.ctrlKey || event.metaKey;
      // F12 — «Сохранить как» в Word; полю ввода эта клавиша не нужна.
      if (event.key === 'F12' && !ctrl && !event.altKey) {
        event.preventDefault();
        if (active) void saveDocumentAs(active);
        return;
      }
      if (!ctrl || event.altKey) return;
      // Перебор окон работает и из поля ввода: там Tab с Ctrl ничего не значит.
      if (event.key === 'Tab' || event.key === 'F6') {
        event.preventDefault();
        cycle(event.shiftKey ? -1 : 1);
        return;
      }
      if (event.key === 'F4') {
        event.preventDefault();
        if (active) void closeDocument(active.id);
        return;
      }
      // В поле ввода сочетания принадлежат полю: Ctrl+Z там отменяет набор, а
      // не последнюю правку документа. Особенно это заметно на тексте, который
      // набирают прямо на странице.
      if (isTypingTarget(event.target)) return;
      // Буква — по клавише, а не по символу: в русской раскладке Ctrl+S
      // приходит как «ы».
      const key = letterOf(event);
      if (key === 'o' && !event.shiftKey) {
        event.preventDefault();
        void open();
        return;
      }
      if (key === 'w' && !event.shiftKey) {
        event.preventDefault();
        if (active) void closeDocument(active.id);
        return;
      }
      if (key === 'z' && !event.shiftKey) {
        event.preventDefault();
        void undo();
      } else if (key === 'y' || (key === 'z' && event.shiftKey)) {
        event.preventDefault();
        void redo();
      } else if (key === 's') {
        event.preventDefault();
        if (!active) return;
        void (event.shiftKey ? saveDocumentAs(active) : saveDocument(active));
      } else if (key === 'n') {
        event.preventDefault();
        void createDocument();
      } else if (key === 'p') {
        // Ctrl+P — привычка, которой пользуются, не задумываясь.
        event.preventDefault();
        if (active) setPrintOpen(true);
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [markup, active, documents, createDocument, saveDocument, saveDocumentAs, undoEdit, redoEdit]);

  const minimize = () => void win?.minimize().catch(() => undefined);
  const toggleMaximize = () => void win?.toggleMaximize().catch(() => undefined);
  const close = () => void win?.close().catch(() => undefined);

  const open = async () => {
    const paths = await api.pickFiles([api.READABLE_FILTER, api.PDF_FILTER], true);
    if (paths.length) await openFiles(paths);
  };

  const save = async () => {
    if (!active) return;
    // Штрих, который ещё не лёг в файл, — тоже правка: `saveDocument`
    // допишет его перед сохранением. То же с заполненными полями формы:
    // `hasUnsaved` знает и о них. А документу из временной папки сохранять
    // есть что и без правок: на диске человека его нет вовсе.
    if (!hasUnsaved(active.id) && !active.converted && !markup.dirty) {
      notify({
        kind: 'error',
        title: t('shell.titleBar.save.nothing'),
        detail: t('shell.titleBar.save.nothingDetail'),
      });
      return;
    }
    await saveDocument(active);
  };

  const saveAs = async () => {
    if (!active) return;
    await saveDocumentAs(active);
  };

  // Печать открывает своё окно: принтер, копии, диапазон и раскладка — всё
  // наше, и то, что видно в предпросмотре, выйдет из принтера.
  const print = () => {
    if (!active) return;
    setPrintOpen(true);
  };

  /**
   * Отдать документ наружу — в почту, мессенджер или на устройство рядом.
   *
   * Сохранять заранее не просим: отправляется файл, открытый **сейчас**, а
   * после правки «на месте» это временная копия, где все изменения уже есть.
   * Требовать «Сохранить» перед отправкой значило бы заставлять человека
   * записывать правки в оригинал только ради того, чтобы отправить копию.
   */
  const share = async () => {
    if (!active || sharing) return;
    setSharing(true);
    try {
      const outcome = await api.shareDocument(active.path, active.name);
      // Успех системного окна виден на экране — оно и есть подтверждение.
      // А вот отступление на почту нужно объяснить, иначе непонятно, почему
      // вместо привычной панели открылось письмо.
      if (outcome.method === 'mail') {
        notify({
          kind: 'success',
          title: t('shell.titleBar.share.mailTitle'),
          detail: outcome.note ?? t('shell.titleBar.share.mailDefault'),
        });
      }
    } catch (error) {
      notify({
        kind: 'error',
        title: t('shell.titleBar.share.failedTitle'),
        detail: error instanceof Error ? error.message : String(error),
      });
    } finally {
      setSharing(false);
    }
  };

  return (
    <div
      // Подсказки не должны уезжать под шапку: по этой метке они узнают, где
      // кончается шапка окна.
      data-app-chrome="top"
      className="flex h-9 shrink-0 items-stretch border-b border-line bg-sunken text-secondary"
    >
      {/* Панель быстрого доступа. Вне drag-region — иначе клики «съедаются».
          Кнопок здесь намеренно мало: всё, что нужно постоянно, живёт в
          строке состояния, а редкие команды — в палитре по Ctrl+K. */}
      <div className="flex shrink-0 items-center gap-0.5 px-2">
        <QuickButton
          icon={FilePlus2}
          label={t('shell.titleBar.quick.new')}
          onClick={() => void createDocument()}
        />
        <QuickButton icon={FolderOpen} label={t('shell.titleBar.quick.open')} onClick={() => void open()} />
        <QuickButton
          icon={Save}
          label={
            active?.temporary
              ? t('shell.titleBar.quick.saveTemporary')
              : active && hasUnsaved(active.id)
                ? t('shell.titleBar.quick.saveDirty')
                : t('shell.titleBar.quick.saveClean')
          }
          onClick={() => void save()}
          disabled={!active}
          marked={Boolean(active && hasUnsaved(active.id))}
        />
        <QuickButton
          icon={SaveAll}
          label={t('shell.titleBar.quick.saveAs')}
          onClick={() => void saveAs()}
          disabled={!active}
        />
        <span className="mx-1 h-4 w-px bg-panel" />
        <QuickButton
          icon={Undo2}
          label={t('shell.titleBar.quick.undo')}
          onClick={() => void undo()}
          disabled={!canUndo}
        />
        <QuickButton
          icon={Redo2}
          label={t('shell.titleBar.quick.redo')}
          onClick={() => void redo()}
          disabled={!canRedo}
        />
        <span className="mx-1 h-4 w-px bg-panel" />
        <QuickButton
          icon={Printer}
          label={t('shell.titleBar.quick.print')}
          onClick={print}
          disabled={!active}
        />
        <QuickButton
          icon={Share2}
          label={t('shell.titleBar.quick.share')}
          onClick={() => void share()}
          disabled={!active}
          busy={sharing}
        />
      </div>

      {/* Вкладки документов — между быстрым доступом и поиском. Полоса
          занимает всю свободную ширину заголовка: вкладок бывает много, и
          обрезать их на середине экрана незачем. Пустое место внутри полосы —
          зона перетаскивания окна (атрибут стоит на самой полосе, а вкладки
          внутри помечены ролью `tab`, и по ним окно не поедет). */}
      <div className="flex min-w-0 flex-1 items-center gap-1 px-2">
        <span data-tauri-drag-region className="h-full min-w-2 shrink-0" />
        <DocumentTabs />
        <DocumentListButton onOpen={() => void open()} />
      </div>

      <div className="flex shrink-0 items-center px-2">
        <DocumentSearch />
      </div>

      {/* Кнопки управления окном. Подсказки — свои, как у быстрого доступа:
          системной рамки у окна нет, и значок без подписи ни о чём не
          говорит. */}
      <div className="flex items-stretch">
        <Tooltip label={t('shell.titleBar.window.minimize')}>
          <button
            type="button"
            aria-label={t('shell.titleBar.window.minimize')}
            onClick={minimize}
            className="flex w-11 items-center justify-center transition-colors hover:bg-panel hover:text-primary"
          >
            <Minus className="h-4 w-4" />
          </button>
        </Tooltip>
        <Tooltip
          label={maximized ? t('shell.titleBar.window.restore') : t('shell.titleBar.window.maximize')}
        >
          <button
            type="button"
            aria-label={maximized ? t('shell.titleBar.window.restore') : t('shell.titleBar.window.maximize')}
            onClick={toggleMaximize}
            className="flex w-11 items-center justify-center transition-colors hover:bg-panel hover:text-primary"
          >
            {maximized ? <Copy className="h-3.5 w-3.5" /> : <Square className="h-3.5 w-3.5" />}
          </button>
        </Tooltip>
        <Tooltip label={t('common.close')}>
          <button
            type="button"
            aria-label={t('common.close')}
            onClick={close}
            className="flex w-11 items-center justify-center transition-colors hover:bg-danger hover:text-danger-on"
          >
            <X className="h-4 w-4" />
          </button>
        </Tooltip>
      </div>

      {printOpen && <PrintDialog onClose={() => setPrintOpen(false)} />}
    </div>
  );
}
