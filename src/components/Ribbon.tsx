/**
 * Лента команд.
 *
 * Содержимое вкладок с инструментами **строится из каталога**, а не пишется
 * здесь руками. Так вкладка и палитра по Ctrl+K не могут разойтись: инструмент
 * появляется в ленте ровно тогда, когда появляется запись в `app/catalog.ts`,
 * и лежит там, где написано в её полях `tab` и `group`.
 *
 * Вручную собраны только две вкладки — «Главная» и «Комментарии». На них не
 * инструменты, а режимы указателя, масштаб и палитра разметки: у этих кнопок
 * нет ни панели, ни записи в каталоге, зато есть состояние «нажата».
 *
 * Кнопки бывают двух пород, и это важно различать:
 *  — **режимы указателя** (рука, выделение, маркер) переключают то, что делает
 *    мышь на странице, и остаются нажатыми;
 *  — **действия** открывают панель инструмента или выполняют операцию.
 */

import clsx from 'clsx';
import {
  Sparkles,
  ChevronDown,
  ChevronUp,
  Crop,
  Eraser,
  FileDown,
  FilePenLine,
  FileText,
  Grid2x2,
  ImagePlus,
  Keyboard,
  MessageSquarePlus,
  MessagesSquare,
  Hand,
  Highlighter,
  Images,
  Link2,
  MousePointer2,
  Pencil,
  QrCode,
  Replace,
  ScanText,
  Settings2,
  Signature,
  Square,
  StickyNote,
  WandSparkles,
  Circle,
  Pipette,
  RectangleHorizontal,
  type LucideIcon,
} from 'lucide-react';
import { useCallback, useEffect, useRef, useState, type KeyboardEvent as ReactKeyboardEvent } from 'react';

import * as api from '../api/client';
import { TABS, ribbonGroups, type TabId } from '../app/catalog';
import { pointerHint, pointerLabel } from '../app/modes';
import { signal, SIGNALS } from '../app/hotkeys';
import { useReview } from '../app/review';
import { insertImageOnPage } from './EditorLayer';
import { FindReplaceDialog } from './FindReplaceDialog';
import { ModeChip } from './ModeChip';
import { NoteToolbar } from './NoteToolbar';
import { useStore } from '../app/store';
import type { MessageKey } from '../lang/areas';
import { useLang } from '../lang/react';
import {
  HIGHLIGHT_COLORS,
  INK_COLORS,
  INK_WIDTHS,
  NOTE_BACKGROUNDS,
  isTransparent,
  swatchBackground,
  useView,
  type PointerTool,
} from '../app/view';
import { IconButton, Tooltip } from './ui';

export type RibbonTab = TabId;

// ---------------------------------------------------------------------------
// Кнопки
// ---------------------------------------------------------------------------

function RibbonButton({
  icon: Icon,
  label,
  hint,
  onClick,
  active,
  disabled,
  tone,
}: {
  icon: LucideIcon;
  label: string;
  /** Пояснение в подсказке: что делает кнопка и чем отличается от соседней. */
  hint: string;
  onClick: () => void;
  active?: boolean;
  disabled?: boolean;
  tone?: string;
}) {
  const { t } = useLang();
  const button = (
    <button
      type="button"
      onClick={onClick}
      disabled={disabled}
      aria-pressed={active}
      className={clsx(
        'flex h-[52px] w-[78px] shrink-0 flex-col items-center justify-center gap-1 rounded-lg',
        'border px-1 transition-colors',
        disabled
          ? 'cursor-not-allowed border-transparent text-disabled'
          : active
            ? 'border-accent-strong bg-accent-soft text-accent-soft-fg'
            : 'border-transparent text-secondary hover:border-line-mid hover:bg-panel hover:text-primary',
      )}
    >
      <Icon className={clsx('h-[18px] w-[18px]', !disabled && !active && tone)} />
      {/* Подпись может занять две строки: длинное название обрезалось
          многоточием, а по нему ничего не понять. */}
      {/* Перенос посреди длинного слова — с переносом, а не обрезкой: одно
          слово вроде «Прямоугольник» в ширину кнопки не помещается, и без
          этого от него оставались бы две крайние буквы. */}
      <span className="line-clamp-2 w-full hyphens-auto break-words text-center text-[10.5px] font-medium leading-tight">
        {label}
      </span>
    </button>
  );

  // Подпись у кнопки есть рядом со значком, но подсказка всё равно нужна: у
  // заблокированной кнопки она объясняет, почему та не работает, у остальных —
  // чем кнопка отличается от соседней. Подсказка — общая, как везде в окне, а
  // не системная: появляется через паузу и держит тон окна.
  const tip = disabled ? t('shell.ribbon.needsDocument') : hint;
  return (
    <Tooltip label={tip} wrap className="shrink-0">
      {button}
    </Tooltip>
  );
}

function Group({ title, children }: { title: MessageKey; children: React.ReactNode }) {
  const { t } = useLang();
  return (
    <div className="flex shrink-0 flex-col items-center gap-0.5 border-r border-line px-2 pb-0.5 last:border-r-0">
      <div className="flex items-start gap-0.5">{children}</div>
      <span className="text-[10px] uppercase tracking-wider text-muted">{t(title)}</span>
    </div>
  );
}

/**
 * Оформление того инструмента, который выбран сейчас.
 *
 * Три палитры разом в ленту не помещаются, а показывать все всегда — значит
 * заставить искать нужную глазами. Поэтому группа следует за инструментом:
 * взял карандаш — видишь цвета карандаша, взял заметку — её оформление.
 */
function StyleGroup() {
  const view = useView();
  const style = view.markupStyle;
  const { t } = useLang();

  // У текста своя панель — та же, что всплывает над рамкой ввода на странице.
  // Держать в ленте её копию значило бы иметь два набора одних и тех же
  // кнопок, которые однажды разойдутся. Блок и «машинка» берут оформление
  // заметки (`noteLook`), поэтому и панель у них та же.
  const typing = view.tool === 'edit' && view.editorOnPage?.action === 'block';
  if (typing) {
    return (
      <div className="flex shrink-0 flex-col items-center gap-0.5 border-r border-line px-2 pb-0.5">
        <div className="flex h-[52px] items-center">
          <NoteToolbar />
        </div>
        <span className="text-[9px] uppercase tracking-wider text-faint">{t('shell.ribbon.style.appearance')}</span>
      </div>
    );
  }

  // У фигур своё оформление: контур и заливка — два независимых цвета.
  if (view.tool === 'rect' || view.tool === 'ellipse') return <ShapeStyle />;

  const isPen = view.tool === 'pen';
  const colors = isPen ? INK_COLORS : HIGHLIGHT_COLORS;
  const current = isPen ? style.ink : style.highlight;

  // Палитра оформления живёт рядом с разметкой, а не на «Главной» всегда:
  // пока маркер не взят, она занимает место и предлагает то, чем сейчас не
  // пользуются.
  const marking =
    view.tool === 'highlight' ||
    view.tool === 'pen' ||
    view.tool === 'eraser' ||
    (view.tool === 'edit' && view.editorOnPage?.action === 'block');
  if (!marking) return null;

  return (
    <div className="flex shrink-0 flex-col items-center gap-0.5 border-r border-line px-2 pb-0.5">
      <div className="flex h-[52px] items-center gap-2">
        <div className="grid grid-cols-3 gap-1">
          {colors.map((color) => (
            <Tooltip key={color} label={t('shell.ribbon.style.color', { color })}>
              <button
                type="button"
                aria-label={t('shell.ribbon.style.color', { color })}
                aria-pressed={current.toLowerCase() === color.toLowerCase()}
                onClick={() => view.setMarkupStyle(isPen ? { ink: color } : { highlight: color })}
                className={clsx(
                  'h-5 w-5 rounded-full border transition-transform',
                  current.toLowerCase() === color.toLowerCase()
                    ? 'scale-110 border-white ring-1 ring-white/70'
                    : 'border-black/40 hover:scale-110',
                )}
                style={{ background: color }}
              />
            </Tooltip>
          ))}
        </div>

        {isPen && (
          <Widths
            current={style.inkWidth}
            color={style.ink}
            onPick={(inkWidth) => view.setMarkupStyle({ inkWidth })}
          />
        )}

        {/* Режим маркера — «Только текст» и «Свободно» — живёт в меню чипа
            активного режима: это не оформление, а способ работы инструмента,
            и в группе «Оформление» он стоял рядом с цветом штриха, который
            значит другое. */}
      </div>
      <span className="text-[9px] uppercase tracking-wider text-faint">
        {isPen ? t('shell.ribbon.style.pen') : t('shell.ribbon.style.marker')}
      </span>
    </div>
  );
}

// ---------------------------------------------------------------------------

/** Значение для `<input type="color">`: ему нужен полный `#rrggbb`. */
function hexColor(color: string, fallback: string): string {
  return /^#[0-9a-f]{6}$/i.test(color) ? color : fallback;
}

/**
 * Палитра в один ряд: кружки цветов, выбранный обведён.
 *
 * Ряд, а не сетка: под палитрой стоит подпись, а обе палитры фигуры должны
 * уместиться в высоту кнопки ленты. «Без заливки» рисуется штриховкой —
 * пустой кружок читался бы как белый цвет.
 */
function Swatches({
  colors,
  current,
  label,
  colorLabel,
  onPick,
}: {
  colors: readonly string[];
  current: string;
  /** Подпись под палитрой. */
  label: MessageKey;
  /** Подсказка с цветом: «Контур #000000». */
  colorLabel: MessageKey;
  onPick: (color: string) => void;
}) {
  const { t } = useLang();
  return (
    <div className="flex flex-col items-center gap-0.5">
      <div className="flex items-center gap-1">
        {colors.map((color) => {
          const name = isTransparent(color)
            ? t('shell.ribbon.shape.noFill')
            : t(colorLabel, { color });
          const selected = current.toLowerCase() === color.toLowerCase();
          return (
            <Tooltip key={color} label={name}>
              <button
                type="button"
                aria-label={name}
                aria-pressed={selected}
                onClick={() => onPick(color)}
                className={clsx(
                  'h-5 w-5 rounded-full border transition-transform',
                  selected
                    ? 'scale-110 border-white ring-1 ring-white/70'
                    : 'border-black/40 hover:scale-110',
                )}
                style={{ background: swatchBackground(color) }}
              />
            </Tooltip>
          );
        })}
      </div>
      <span className="text-[9px] uppercase tracking-wider text-faint">{t(label)}</span>
    </div>
  );
}

/**
 * Толщины линии.
 *
 * В ряд, а не столбиком: в столбике на каждую кнопку оставалось по 11 точек,
 * и попасть в них было нечем. Кнопка не ниже 28 точек, у выбранной — рамка.
 */
function Widths({
  current,
  color,
  onPick,
}: {
  current: number;
  color: string;
  onPick: (width: number) => void;
}) {
  const { t } = useLang();
  return (
    <div className="flex items-center gap-1 rounded-md border border-line bg-base px-1.5 py-1">
      {INK_WIDTHS.map((width) => (
        <Tooltip key={width} label={t('shell.ribbon.style.width', { width })}>
          <button
            type="button"
            aria-label={t('shell.ribbon.style.width', { width })}
            aria-pressed={current === width}
            onClick={() => onPick(width)}
            className={clsx(
              'flex h-7 w-9 items-center justify-center rounded border transition-colors',
              current === width
                ? 'border-accent-strong bg-accent-soft'
                : 'border-transparent hover:bg-panel',
            )}
          >
            <span
              className="w-6 rounded-full"
              style={{
                height: Math.min(8, width),
                background: current === width ? color : 'var(--fg-muted)',
              }}
            />
          </button>
        </Tooltip>
      ))}
    </div>
  );
}

/**
 * Оформление фигур: контур, заливка и толщина контура.
 *
 * Контур и заливка — два независимых цвета, поэтому и палитры две. Заливка
 * начинается с «без заливки»: чаще всего место на листе обводят, а не
 * закрашивают. Произвольный цвет даёт системное окно выбора, а пипетка берёт
 * цвет прямо с листа — но она есть не во всех сборках WebView2, и там кнопки
 * просто не будет.
 */
function ShapeStyle() {
  const view = useView();
  const style = view.markupStyle;
  const { t } = useLang();

  /**
   * Пипетка: своя, на GDI.
   *
   * Раньше здесь был `EyeDropper` браузера, но в WebView2 он не умеет
   * показывать свою панель и отказывает молча: кнопка выглядела как
   * «ничего не произошло». Теперь цвет берёт ядро, а кнопка есть всегда.
   */
  const [picking, setPicking] = useState<'stroke' | 'fill' | null>(null);
  const [live, setLive] = useState<string | null>(null);
  const [failure, setFailure] = useState<string | null>(null);

  const pick = async (what: 'stroke' | 'fill') => {
    setPicking(what);
    setLive(null);
    setFailure(null);
    try {
      const color = await api.pickScreenColor();
      if (color) {
        view.setMarkupStyle(what === 'stroke' ? { shapeStroke: color } : { shapeFill: color });
      }
    } catch (error) {
      setFailure(error instanceof Error ? error.message : String(error));
    } finally {
      setPicking(null);
      setLive(null);
    }
  };

  // Пока пипетка включена, показываем цвет под курсором: без подсказки
  // человек выбирает пиксель вслепую.
  useEffect(() => {
    if (!picking) return undefined;
    let alive = true;
    const timer = window.setInterval(() => {
      void api
        .screenColorUnderCursor()
        .then((color) => {
          if (alive) setLive(color);
        })
        .catch(() => {});
    }, 120);
    return () => {
      alive = false;
      window.clearInterval(timer);
    };
  }, [picking]);

  return (
    <div className="relative flex shrink-0 flex-col items-center gap-0.5 border-r border-line px-2 pb-0.5">
      <div className="flex h-[52px] items-center gap-2">
        <Swatches
          colors={INK_COLORS}
          current={style.shapeStroke}
          label="shell.ribbon.shape.outline"
          colorLabel="shell.ribbon.shape.outlineColor"
          onPick={(shapeStroke) => view.setMarkupStyle({ shapeStroke })}
        />
        <Swatches
          colors={NOTE_BACKGROUNDS}
          current={style.shapeFill}
          label="shell.ribbon.shape.fill"
          colorLabel="shell.ribbon.shape.fillColor"
          onPick={(shapeFill) => view.setMarkupStyle({ shapeFill })}
        />
        <Widths
          current={style.shapeWidth}
          color={style.shapeStroke}
          onPick={(shapeWidth) => view.setMarkupStyle({ shapeWidth })}
        />
        <div className="flex flex-col gap-1">
          {(['stroke', 'fill'] as const).map((what) => {
            const stroke = what === 'stroke';
            const title = stroke
              ? t('shell.ribbon.shape.strokeWord')
              : t('shell.ribbon.shape.fillWord');
            const value = stroke ? style.shapeStroke : style.shapeFill;
            return (
              <div key={what} className="flex items-center gap-1">
                <Tooltip
                  focus={false}
                  label={t('shell.ribbon.shape.customColor', { what: title })}
                >
                  <input
                    type="color"
                    aria-label={t('shell.ribbon.shape.customColorShort', { what: title })}
                    value={hexColor(value, stroke ? '#000000' : '#ffffff')}
                    onChange={(event) =>
                      view.setMarkupStyle(
                        stroke ? { shapeStroke: event.target.value } : { shapeFill: event.target.value },
                      )
                    }
                    className="h-5 w-7 cursor-pointer rounded border border-line bg-base p-0"
                  />
                </Tooltip>
                <IconButton
                  icon={<Pipette className="h-3.5 w-3.5" />}
                  label={t('shell.ribbon.shape.eyedropper', { what: title })}
                  size="sm"
                  onClick={() => void pick(what)}
                />
              </div>
            );
          })}
        </div>
      </div>
      <span className="text-[9px] uppercase tracking-wider text-faint">{t('shell.ribbon.shape.groupTitle')}</span>
      {picking && (
        <div className="absolute right-0 top-full z-50 mt-1 flex items-center gap-2 rounded-lg border border-line bg-panel px-3 py-2 text-xs shadow-lg">
          <span
            aria-hidden
            className="h-4 w-4 rounded border border-line-mid"
            style={{ background: live ?? 'transparent' }}
          />
          <span className="font-mono text-secondary">{live ?? '—'}</span>
          <span className="text-muted">{t('shell.ribbon.shape.picker.hint')}</span>
        </div>
      )}
      {failure && (
        <div className="absolute right-0 top-full z-50 mt-1 rounded-lg border border-line bg-panel px-3 py-2 text-xs text-danger-fg shadow-lg">
          {t('shell.ribbon.shape.picker.failed', { reason: failure })}
        </div>
      )}
    </div>
  );
}

// ---------------------------------------------------------------------------
// Общие обработчики
//
// Лента и палитра (Ctrl+K) делают одно и то же: правило работы не должно
// расходиться между двумя местами, откуда человек начинает действие.
// ---------------------------------------------------------------------------

/**
 * Все адреса из текста — ссылками, одним нажатием.
 *
 * Общий обработчик для ленты и палитры: правило «правка на месте» одно, и
 * по двум местам оно разъехалось бы.
 *
 * Правка «на месте», как и разметка: документ переоткрывается на результат,
 * а на диск его переносит «Сохранить». Отменяется той же историей.
 */
export function useLinkAddresses() {
  const { active, editInPlace, notify } = useStore();
  const { t } = useLang();
  return useCallback(async () => {
    if (!active) return;
    let added = 0;
    let empty = false;
    const done = await editInPlace(
      active,
      t('shell.ribbon.addresses.task'),
      async (source, output) => {
        const report = await api.autolink({ ...source, pages: null }, output);
        added = report.added;
        return report;
      },
      {
        // Ядро отвечает «ноль»: адресов без ссылок в тексте не нашлось. Это
        // не поломка, а обычный ответ — говорим о нём спокойно и одним
        // сообщением, сколько бы раз ни нажали.
        unchanged: (result) => {
          if ((result as { added?: number } | null)?.added !== 0) return false;
          empty = true;
          return true;
        },
      },
    );
    if (empty) {
      notify({
        id: 'autolink',
        kind: 'info',
        title: t('shell.ribbon.addresses.noneTitle'),
        // Не «что делать», а шаги: где искать причину и что нажать.
        detail: t('shell.ribbon.addresses.noneDetail'),
      });
      return;
    }
    if (done) {
      notify({
        id: 'autolink',
        kind: 'success',
        title: t('shell.ribbon.addresses.doneTitle'),
        detail: t('shell.ribbon.addresses.doneDetail', { count: added }),
      });
    }
  }, [active, editInPlace, notify, t]);
}

/**
 * Вставка картинки посреди листа.
 *
 * Общий обработчик для ленты и палитры. Инструмент в списке закрываем:
 * картинка вставляется прямо на лист, а панель рядом с ней только мешает.
 */
export function useInsertImage() {
  const { active, setTool } = useStore();
  const view = useView();
  return useCallback(() => {
    setTool(null);
    if (active) insertImageOnPage(view, active);
  }, [active, setTool, view]);
}

// ---------------------------------------------------------------------------

export function Ribbon({
  onOpenPalette,
  organizerOpen,
  onOpenOrganizer,
}: {
  onOpenPalette: () => void;
  /** Окно «Органайзер страниц» открыто: его кнопка подсвечена. */
  organizerOpen: boolean;
  onOpenOrganizer: () => void;
}) {
  const { active, activeTool, setTool, notify, runTask, openFiles } = useStore();
  const view = useView();
  const review = useReview();
  const { t } = useLang();
  const [tab, setTab] = useState<RibbonTab>('home');
  // Окно поиска и замены: открывается кнопкой ленты и закрывается само.
  const [findOpen, setFindOpen] = useState(false);
  // Ctrl+F1 сворачивает ленту до строки вкладок — как в Word.
  const [collapsed, setCollapsed] = useState(false);
  // В узком окне строка вкладок прокручивается, и выбранная вкладка может
  // уехать за край: человек видел бы обрезанное название. Показываем её.
  const activeTab = useRef<HTMLButtonElement>(null);

  // Переключение с клавиатуры: фокус должен переехать на новую вкладку, а при
  // щелчке мышью — остаться где был.
  const keyboardNav = useRef(false);

  useEffect(() => {
    activeTab.current?.scrollIntoView({ block: 'nearest', inline: 'nearest' });
    if (keyboardNav.current) {
      keyboardNav.current = false;
      activeTab.current?.focus();
    }
  }, [tab]);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if ((event.ctrlKey || event.metaKey) && event.key === 'F1') {
        event.preventDefault();
        setCollapsed((value) => !value);
      }
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, []);

  const hasDocument = Boolean(active?.info);
  const editorMode = view.tool === 'edit' ? (view.editorOnPage?.action ?? null) : null;

  // Режим указателя — это работа на листе, а панель инструмента — другой
  // раздел: нажата должна быть ровно одна кнопка, поэтому панель закрывается.
  const pointer = (tool: PointerTool) => ({
    active: view.tool === tool,
    onClick: () => {
      setTool(null);
      view.setTool(tool);
    },
  });

  /**
   * Уход из режима указателя и правки.
   *
   * Человек перешёл в другой раздел — на другую вкладку ленты или к панели
   * инструмента, — а на ленте оставалась нажатой кнопка прежнего режима:
   * «Замазать» подсвечен, хотя человек уже работает в панели «Скрыть данные».
   * Режим говорит, что делает мышь на листе, и в другом разделе он только
   * мешает.
   */
  const leaveMode = () => view.toggleEditor(null);

  /** Перейти на вкладку: развернуть ленту и выйти из режима указателя. */
  const selectTab = (next: RibbonTab) => {
    setTab(next);
    setCollapsed(false);
    leaveMode();
  };

  /**
   * Стрелки переключают вкладки — как в любом списке вкладок; Home и End — к
   * первой и последней. Фокус переезжает вместе с выбором.
   */
  const onTabsKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    if (
      event.key !== 'ArrowRight' &&
      event.key !== 'ArrowLeft' &&
      event.key !== 'Home' &&
      event.key !== 'End'
    ) {
      return;
    }
    const at = TABS.findIndex((item) => item.id === tab);
    if (at === -1) return;
    const count = TABS.length;
    const next =
      event.key === 'ArrowRight'
        ? (at + 1) % count
        : event.key === 'ArrowLeft'
          ? (at - 1 + count) % count
          : event.key === 'Home'
            ? 0
            : count - 1;
    event.preventDefault();
    keyboardNav.current = true;
    selectTab(TABS[next].id);
  };

  /** Открыть панель инструмента; нажатая ещё раз — закрыть её. */
  const openTool = (id: string) => {
    leaveMode();
    setTool(activeTool === id ? null : id);
  };

  /** Адреса из текста — ссылками: обработчик общий с палитрой. */
  const linkAddresses = useLinkAddresses();

  /** Вставка картинки посреди листа: обработчик общий с палитрой. */
  const insertImage = useInsertImage();

  /** DjVu отдельной панели не заслуживает: выбрал файл — получил PDF. */
  const convertDjvu = async () => {
    const paths = await api.pickFiles([{ nameKey: 'file.djvu', extensions: ['djvu', 'djv'] }], true);
    if (!paths.length) return;
    const result = await runTask(t('shell.ribbon.djvu.task'), async () => {
      const outputs: string[] = [];
      for (const path of paths) {
        const suggestion = await api.suggestOutput(path, '', 'pdf');
        const outcome = await api.djvuToPdf(path, undefined, suggestion);
        outputs.push(...outcome.outputs);
      }
      return outputs;
    });
    if (result?.length) {
      notify({
        kind: 'success',
        title: t('shell.ribbon.djvu.doneTitle'),
        detail: t('shell.ribbon.djvu.doneDetail', { count: result.length }),
        outputs: result,
      });
      await openFiles(result);
    }
  };

  return (
    <header className="z-20 flex shrink-0 flex-col border-b border-line bg-sunken">
      {/* Вкладки */}
      <div className="flex items-end gap-2 px-2 pt-1">
        <div
          role="tablist"
          aria-label={t('shell.ribbon.tabs.label')}
          onKeyDown={onTabsKeyDown}
          className="flex min-w-0 flex-1 items-end gap-0.5 overflow-x-auto"
        >
          {TABS.map((item) => (
            <Tooltip key={item.id} label={t(item.hint)} wrap className="shrink-0">
              <button
                ref={item.id === tab ? activeTab : undefined}
                id={`ribbon-tab-${item.id}`}
                type="button"
                role="tab"
                aria-selected={tab === item.id}
                aria-controls="ribbon-panel"
                // Фокус на одной вкладке — выбранной; соседние достижимы стрелками.
                tabIndex={tab === item.id ? 0 : -1}
                onClick={() => selectTab(item.id)}
                className={clsx(
                  'shrink-0 rounded-t-md px-3 py-1 text-xs font-medium transition-colors',
                  tab === item.id
                    ? 'bg-base text-primary'
                    : 'text-muted hover:text-primary',
                )}
              >
                {t(item.label)}
              </button>
            </Tooltip>
          ))}
        </div>

        <div className="flex shrink-0 items-center gap-1 pb-1">
          {/* Что делает мышь прямо сейчас. Раньше это было видно только на
              вкладке с нужной кнопкой: уйдя на другую вкладку, человек
              терял из виду, что маркер всё ещё взят, и удивлялся, почему
              выделение не работает. Чип виден с любой вкладки, рядом с ним
              стоит пояснение, а в самом чипе живут настройки режима. */}
          <ModeChip />

          <IconButton
            icon={<Keyboard className="h-4 w-4" />}
            label={t('shell.ribbon.hotkeys')}
            size="sm"
            onClick={() => signal(SIGNALS.showHotkeys)}
          />
          <IconButton
            icon={collapsed ? <ChevronDown className="h-4 w-4" /> : <ChevronUp className="h-4 w-4" />}
            label={collapsed ? t('shell.ribbon.expand') : t('shell.ribbon.collapse')}
            size="sm"
            onClick={() => setCollapsed((value) => !value)}
          />
          <Tooltip
            label={t('shell.ribbon.palette.hint')}
            wrap
            className="shrink-0"
          >
            <button
              type="button"
              onClick={onOpenPalette}
              className="flex items-center gap-1.5 rounded-md border border-line px-2.5 py-1 text-[11px] text-secondary transition-colors hover:border-line-mid hover:text-primary"
            >
              <Grid2x2 className="h-3.5 w-3.5" />
              {t('shell.ribbon.palette.label')}
              <kbd className="ml-1 rounded bg-panel px-1 text-[9px] text-muted">
                Ctrl+K
              </kbd>
            </button>
          </Tooltip>
          <IconButton
            icon={<Sparkles className="h-4 w-4" />}
            label={t('shell.ribbon.ai')}
            size="sm"
            onClick={() => openTool('models')}
          />
          <IconButton
            icon={<Settings2 className="h-4 w-4" />}
            label={t('shell.ribbon.settings')}
            size="sm"
            onClick={() => openTool('settings')}
          />
        </div>
      </div>

      {/* Команды выбранной вкладки */}
      <div
        role="tabpanel"
        id="ribbon-panel"
        aria-labelledby={`ribbon-tab-${tab}`}
        className={clsx(
          'flex items-stretch gap-1 overflow-x-auto bg-base px-2 py-1.5',
          collapsed && 'hidden',
        )}
      >
        {tab === 'home' && (
          <>
            <Group title="shell.ribbon.group.pointer">
              <RibbonButton
                icon={Hand}
                label={t(pointerLabel('hand'))}
                hint={t(pointerHint('hand', view.markupStyle))}
                {...pointer('hand')}
              />
              <RibbonButton
                icon={MousePointer2}
                label={t(pointerLabel('select'))}
                hint={t(pointerHint('select', view.markupStyle))}
                {...pointer('select')}
              />
              <RibbonButton
                icon={Crop}
                label={t(pointerLabel('snapshot'))}
                hint={t(pointerHint('snapshot', view.markupStyle))}
                {...pointer('snapshot')}
              />
            </Group>

            {/* Разметка живёт на «Главной», а не в отдельной вкладке:
                человек берёт маркер между чтением и правкой, и искать его
                по вкладкам — лишний шаг. */}
            <Group title="shell.ribbon.group.markup">
              <RibbonButton
                icon={Highlighter}
                label={t(pointerLabel('highlight'))}
                hint={t(pointerHint('highlight', view.markupStyle))}
                {...pointer('highlight')}
              />
              {/* Один «Текст» на оба вида набора: рамка и «машинка». Вид
                  выбирают в подсказке над листом — на ленте две кнопки с одной
                  панелью шрифта путали больше, чем помогали. */}
              <RibbonButton
                icon={StickyNote}
                label={t('shell.ribbon.button.addText')}
                hint={t('shell.ribbon.button.addTextHint')}
                active={editorMode === 'block'}
                onClick={() => {
                  setTool(null);
                  view.toggleEditor('block');
                }}
              />
              <RibbonButton
                icon={Pencil}
                label={t(pointerLabel('pen'))}
                hint={t(pointerHint('pen', view.markupStyle))}
                {...pointer('pen')}
              />
              <RibbonButton
                icon={Eraser}
                label={t(pointerLabel('eraser'))}
                hint={t(pointerHint('eraser', view.markupStyle))}
                {...pointer('eraser')}
              />
              <RibbonButton
                icon={RectangleHorizontal}
                label={t(pointerLabel('rect'))}
                hint={t('shell.ribbon.button.rectHint')}
                {...pointer('rect')}
              />
              <RibbonButton
                icon={Circle}
                label={t(pointerLabel('ellipse'))}
                hint={t('shell.ribbon.button.ellipseHint')}
                {...pointer('ellipse')}
              />
            </Group>

            <StyleGroup />

            {/* Правка готового документа — режимы, а не панели: нажатая кнопка
                остаётся нажатой, пока режим включён. Действия над объектом —
                по правой кнопке на самом листе. */}
            <Group title="shell.ribbon.group.textEdit">
              <RibbonButton
                icon={FilePenLine}
                label={t('shell.ribbon.button.editText')}
                hint={t('shell.ribbon.button.editTextHint')}
                tone="text-accent-soft-fg"
                active={editorMode === 'replace'}
                disabled={!hasDocument}
                onClick={() => {
                  setTool(null);
                  view.toggleEditor('replace');
                }}
              />
              <RibbonButton
                icon={Replace}
                label={t('shell.ribbon.button.findReplace')}
                hint={t('shell.ribbon.button.findReplaceHint')}
                tone="text-accent-soft-fg"
                disabled={!hasDocument}
                onClick={() => setFindOpen(true)}
              />
              <RibbonButton
                icon={Images}
                label={t('shell.ribbon.button.editImages')}
                hint={t('shell.ribbon.button.editImagesHint')}
                tone="text-success-fg"
                active={editorMode === 'image'}
                disabled={!hasDocument}
                onClick={() => {
                  setTool(null);
                  view.toggleEditor('image');
                }}
              />
              <RibbonButton
                icon={Signature}
                label={t('shell.ribbon.button.signature')}
                hint={t('shell.ribbon.button.signatureHint')}
                active={activeTool === 'signature'}
                onClick={() => openTool('signature')}
                disabled={!hasDocument}
                tone="text-accent-soft-fg"
              />
              <RibbonButton
                icon={FileText}
                label={t('shell.ribbon.button.fillForms')}
                hint={t('shell.ribbon.button.fillFormsHint')}
                active={view.formMode}
                onClick={() => view.setFormMode(!view.formMode)}
                disabled={!hasDocument || !active?.info?.hasFormFields}
                tone="text-success-fg"
              />
              <RibbonButton
                icon={ImagePlus}
                label={t('shell.ribbon.button.insertImage')}
                hint={t('shell.ribbon.button.insertImageHint')}
                tone="text-success-fg"
                disabled={!hasDocument}
                onClick={insertImage}
              />
            </Group>

            {/* «Адреса» — правка PDF, а не рецензирование: человек нашёл в
                тексте адрес и хочет, чтобы по нему можно было щёлкнуть. */}
            <Group title="shell.ribbon.group.links">
              <RibbonButton
                icon={WandSparkles}
                label={t('shell.ribbon.button.addresses')}
                hint={t('shell.ribbon.button.addressesHint')}
                onClick={() => void linkAddresses()}
                disabled={!hasDocument}
              />
            </Group>
          </>
        )}

        {tab === 'edit' && (
          <>
            {/* Рецензирование — рядом с наложением и ссылками: это тоже работа
                над чужим текстом, а не правка своего. */}
            {/* Список правок — отдельно от того, чем правку добавляют:
                «Правки · N» открывает окно, а «Добавить примечание» и
                «Добавить правку» — режимы на листе. */}
            <Group title="shell.ribbon.group.list">
              <RibbonButton
                icon={MessagesSquare}
                label={
                  review.open > 0
                    ? t('shell.ribbon.button.revisionsWithCount', { count: review.open })
                    : t('shell.ribbon.button.revisions')
                }
                hint={t('shell.ribbon.button.revisionsHint')}
                tone="text-warning-fg"
                active={view.reviewOpen}
                disabled={!hasDocument}
                onClick={() => view.setReviewOpen(!view.reviewOpen)}
              />
            </Group>

            <Group title="shell.ribbon.group.review">
              <RibbonButton
                icon={MessageSquarePlus}
                label={t('shell.ribbon.button.addComment')}
                hint={t('shell.ribbon.button.addCommentHint')}
                tone="text-warning-fg"
                active={view.tool === 'note'}
                disabled={!hasDocument}
                onClick={() => {
                  setTool(null);
                  // Повторное нажатие выключает режим, как у остальных кнопок.
                  if (view.tool === 'note') view.setTool('select');
                  else signal(SIGNALS.newComment);
                }}
              />
              <RibbonButton
                icon={Square}
                label={t('shell.ribbon.button.addReview')}
                hint={t('shell.ribbon.button.addReviewHint')}
                tone="text-danger-fg"
                active={editorMode === 'review'}
                disabled={!hasDocument}
                onClick={() => {
                  setTool(null);
                  view.setReviewOpen(true);
                  view.toggleEditor('review');
                }}
              />
            </Group>

            <Group title="shell.ribbon.group.links">
              <RibbonButton
                icon={Link2}
                label={t('shell.ribbon.button.link')}
                hint={t('shell.ribbon.button.linkHint')}
                {...pointer('link')}
                disabled={!hasDocument}
              />
              {/* QR-коды — рядом со ссылкой: код в документе это молчаливая
                  ссылка, и режим ищет их и делает кликабельными. */}
              <RibbonButton
                icon={QrCode}
                label={t('shell.ribbon.button.findQr')}
                hint={t('shell.ribbon.button.findQrHint')}
                {...pointer('qr')}
                disabled={!hasDocument}
              />
            </Group>

            <Group title="shell.ribbon.group.hide">
              <RibbonButton
                icon={Square}
                label={t(pointerLabel('redact'))}
                hint={t(pointerHint('redact', view.markupStyle))}
                {...pointer('redact')}
              />
              {/* «Скрыть данные» — не режим указателя, а одноимённая панель
                  с вкладки «Защита»: ищет персональные данные и удаляет их из
                  файла. Кнопка называется так же, как там, и подсвечена, пока
                  панель открыта. */}
              <RibbonButton
                icon={ScanText}
                label={t('shell.ribbon.button.hideData')}
                hint={t('shell.ribbon.button.hideDataHint')}
                active={activeTool === 'redact'}
                onClick={() => openTool('redact')}
                disabled={!hasDocument}
                tone="text-danger-fg"
              />
            </Group>

            {/* «Отменить» и «Вернуть» — только в строке заголовка: там они
                видны с любой вкладки, и вторая пара здесь была дублем. */}
          </>
        )}

        {/* Остальные вкладки собираются из каталога. */}
        {tab !== 'home' &&
          tab !== 'edit' &&
          ribbonGroups(tab).map((group) => (
            <Group key={group.title} title={group.title}>
              {group.tools.map((tool) => (
                <RibbonButton
                  key={tool.id}
                  icon={tool.icon}
                  label={t(tool.label)}
                  hint={t(tool.description)}
                  // «Органайзер страниц» открывает окно поверх документа и
                  // остаётся нажатым, пока окно открыто.
                  onClick={() => (tool.window ? onOpenOrganizer() : openTool(tool.id))}
                  active={tool.window ? organizerOpen : activeTool === tool.id}
                  disabled={tool.needsDocument && !hasDocument}
                  tone={tool.tone}
                />
              ))}
            </Group>
          ))}

        {/* DjVu записи в каталоге не имеет: панели у него нет, всё действие —
            выбрать файлы и получить PDF. */}
        {tab === 'convert' && (
          <Group title="shell.ribbon.group.djvu">
            <RibbonButton
              icon={FileDown}
              label={t('shell.ribbon.button.djvuToPdf')}
              hint={t('shell.ribbon.button.djvuToPdfHint')}
              onClick={() => void convertDjvu()}
              tone="text-accent-soft-fg"
            />
          </Group>
        )}
      </div>
      {findOpen && <FindReplaceDialog onClose={() => setFindOpen(false)} />}
    </header>
  );
}
