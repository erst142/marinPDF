/**
 * Строка состояния: пагинация, масштаб, режим показа и свойства документа.
 *
 * Всё, что нужно постоянно, живёт здесь, а не в ленте: масштаб меняют десятки
 * раз за сеанс, и гонять за ним курсор через всё окно наверх — плохая сделка.
 */

import clsx from 'clsx';
import {
  BookOpen,
  ChevronLeft,
  ChevronRight,
  Columns2,
  Expand,
  FileText,
  Maximize,
  Moon,
  MoveHorizontal,
  RotateCcw,
  RotateCw,
  Rows3,
  Sun,
  ZoomIn,
  ZoomOut,
} from 'lucide-react';
import { useEffect, useRef, useState } from 'react';

import { useForms } from '../app/forms';
import { isTypingTarget, letterOf } from '../app/hotkeys';
import { useMarkup } from '../app/markup';
import { useSettings } from '../app/settings';
import { useStore } from '../app/store';
import {
  MARKUP_TOOLS,
  MAX_ZOOM,
  MIN_ZOOM,
  useView,
  type PageLayout,
} from '../app/view';
import type { MessageKey } from '../lang/areas';
import { useLang } from '../lang/react';
import { IconButton, Spinner, Tooltip, formatBytes, isComposingEvent } from './ui';

const LAYOUTS: { id: PageLayout; label: MessageKey; icon: typeof Rows3 }[] = [
  { id: 'continuous', label: 'shell.statusBar.layout.continuous', icon: Rows3 },
  { id: 'single', label: 'shell.statusBar.layout.single', icon: FileText },
  { id: 'spread', label: 'shell.statusBar.layout.spread', icon: BookOpen },
];

/** Ползунок масштаба логарифмический: иначе весь полезный диапазон 25–200 %
 *  ютится в первой пятой части дорожки, а «хвост» до 800 % занимает остальное. */
const toSlider = (zoom: number) =>
  ((Math.log(zoom) - Math.log(MIN_ZOOM)) / (Math.log(MAX_ZOOM) - Math.log(MIN_ZOOM))) * 100;
const fromSlider = (value: number) =>
  Math.exp(Math.log(MIN_ZOOM) + (value / 100) * (Math.log(MAX_ZOOM) - Math.log(MIN_ZOOM)));

export function StatusBar({ pdfiumReady }: { pdfiumReady: boolean | null }) {
  const { t } = useLang();
  const { active, busy } = useStore();
  const view = useView();
  const markup = useMarkup();
  const forms = useForms();
  const settings = useSettings();
  const [pageInput, setPageInput] = useState(String(view.page));
  const pageField = useRef<HTMLInputElement>(null);

  // Ctrl+G и F5 — «Перейти» в Word: курсор в поле номера страницы.
  // Ctrl+Shift+Q — режим QR-кодов: рамка поиска на листе.
  //
  // Сетчик режима живёт в контексте и меняется на каждом рендере, а слушатель
  // клавиш переподписывать на каждом рендере незачем: сетчик держим в ссылке,
  // а в зависимостях — только само состояние режима.
  const tool = view.tool;
  const setToolRef = useRef(view.setTool);
  useEffect(() => {
    setToolRef.current = view.setTool;
  }, [view.setTool]);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      const ctrl = event.ctrlKey || event.metaKey;
      if (ctrl && event.shiftKey && !event.altKey && letterOf(event) === 'q') {
        event.preventDefault();
        setToolRef.current(tool === 'qr' ? 'select' : 'qr');
        return;
      }
      const goKey = (ctrl && !event.shiftKey && !event.altKey && letterOf(event) === 'g') || (event.key === 'F5' && !ctrl);
      if (!goKey) return;
      // F5 в поле ввода — тоже переход: обновлять страницу приложения незачем.
      if (ctrl && isTypingTarget(event.target)) return;
      event.preventDefault();
      pageField.current?.focus();
      pageField.current?.select();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [tool]);

  // Поле номера следует за прокруткой, но не мешает набирать вручную.
  useEffect(() => {
    setPageInput(String(view.page));
  }, [view.page]);

  const total = active?.info?.pageCount ?? 0;

  // Что с разметкой: она ложится в документ сама, через полсекунды после
  // штриха, и запись — это полная пересборка документа.
  //
  // Раньше это стояло в полосе над листом, а та ушла вместе с подсказками
  // режима. Молчать об этом нельзя: человек, проводивший маркером и не
  // увидевший штрих на странице, решил бы, что разметка потерялась. Строка
  // состояния — единственное место, где состояние видно всегда.
  const markupStatus = MARKUP_TOOLS.includes(view.tool)
    ? markup.applying
      ? t('shell.statusBar.markup.applying')
      : markup.dirty
        ? t('shell.statusBar.markup.pending')
        : t('shell.statusBar.markup.auto')
    : null;

  const goTo = (value: string) => {
    const number = Number(value.replace(/\D/g, ''));
    if (!number || number < 1 || number > total) {
      setPageInput(String(view.page));
      return;
    }
    view.requestScroll(number);
  };

  return (
    <footer className="flex h-8 shrink-0 items-center justify-between gap-4 border-t border-line bg-sunken px-3 text-[11px] text-secondary">
      {/* Слева: состояние и путь */}
      <div className="flex min-w-0 flex-1 items-center gap-3">
        {busy ? (
          <span className="flex shrink-0 items-center gap-1.5 text-accent-soft-fg">
            <Spinner className="h-3.5 w-3.5" />
            {t('shell.statusBar.processing')}
          </span>
        ) : (
          <span className="shrink-0 text-muted">{t('common.done')}</span>
        )}
        {/* Статус разметки — рядом с состоянием, а не в меню режима: запись
            идёт полсекунды после штриха, и молчание выглядело бы как потеря. */}
        {markupStatus && (
          <span className="flex shrink-0 items-center gap-1.5 text-faint">
            {markup.applying && <Spinner className="h-3 w-3" />}
            {markupStatus}
          </span>
        )}
        {/* Поля формы, которые ещё не в документе. Метка живёт в строке
            состояния, а не в панели форм: панель можно закрыть, а значения
            останутся не записанными — и без метки об этом никто не узнает. */}
        {forms.dirty && (
          <span className="flex shrink-0 items-center gap-1.5 text-warning-fg">
            {t('shell.statusBar.formsUnwritten')}
          </span>
        )}
        {active?.info && (
          <Tooltip label={active.originalPath} className="min-w-0">
            <span className="min-w-0 truncate text-faint">{active.originalPath}</span>
          </Tooltip>
        )}
      </div>

      {/* По центру: пагинация */}
      {total > 0 && (
        <div className="flex shrink-0 items-center gap-1">
          <IconButton
            icon={<ChevronLeft className="h-4 w-4" />}
            label={t('shell.statusBar.previousPage')}
            size="sm"
            disabled={view.page <= 1}
            onClick={() => view.requestScroll(view.page - 1)}
          />
          <Tooltip label={t('shell.statusBar.gotoPage')}>
            <input
              ref={pageField}
              aria-label={t('shell.statusBar.pageNumber')}
              value={pageInput}
              onChange={(event) => setPageInput(event.target.value)}
              onBlur={(event) => goTo(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === 'Enter' && !isComposingEvent(event.nativeEvent)) goTo((event.target as HTMLInputElement).value);
              }}
              className="h-5 w-9 rounded border border-line bg-base text-center tabular-nums text-primary outline-none focus-visible:border-line-strong"
            />
          </Tooltip>
          <span className="tabular-nums text-faint">/ {total}</span>
          <IconButton
            icon={<ChevronRight className="h-4 w-4" />}
            label={t('shell.statusBar.nextPage')}
            size="sm"
            disabled={view.page >= total}
            onClick={() => view.requestScroll(view.page + 1)}
          />
        </div>
      )}

      {/* Справа: масштаб, режим, свойства */}
      <div className="flex shrink-0 items-center gap-3">
        <div className="flex items-center gap-1.5">
          <IconButton
            icon={<ZoomOut className="h-4 w-4" />}
            label={t('shell.statusBar.zoomOut')}
            size="sm"
            onClick={() => view.zoomBy(1 / 1.25)}
          />
          <input
            type="range"
            min={0}
            max={100}
            step={0.5}
            value={toSlider(view.zoom)}
            onChange={(event) => view.setZoom(fromSlider(Number(event.target.value)))}
            aria-label={t('shell.statusBar.zoom')}
            className="h-1 w-24 cursor-pointer appearance-none rounded-full bg-panel accent-accent"
          />
          <IconButton
            icon={<ZoomIn className="h-4 w-4" />}
            label={t('shell.statusBar.zoomIn')}
            size="sm"
            onClick={() => view.zoomBy(1.25)}
          />
          <Tooltip label={t('shell.statusBar.zoomResetHint')}>
            <button
              type="button"
              // Подсказка имени не даёт: экранным читалкам её не прочесть.
              aria-label={t('shell.statusBar.zoomReset')}
              onClick={() => view.setZoom(1)}
              className="w-10 rounded px-1 text-right tabular-nums transition-colors hover:bg-raised hover:text-primary"
            >
              {Math.round(view.zoom * 100)}%
            </button>
          </Tooltip>
          {/* Режимы показа — тоже сюда: ими пользуются часто, и раньше они
              жили на ленте, в двух шагах от ползунка масштаба, которым
              пользуются в десять раз чаще. */}
          <span className="ml-1 h-4 w-px bg-panel" />
          <IconButton
            icon={<MoveHorizontal className="h-4 w-4" />}
            label={t('shell.statusBar.fitWidth')}
            size="sm"
            active={view.fit === 'width'}
            disabled={!active?.info}
            onClick={() => view.setFit('width')}
          />
          <IconButton
            icon={<Maximize className="h-4 w-4" />}
            label={t('shell.statusBar.fitPage')}
            size="sm"
            active={view.fit === 'page'}
            disabled={!active?.info}
            onClick={() => view.setFit('page')}
          />
          {/* По ширине колонки: на двухколоночных статьях «по ширине страницы»
              текст слишком мелкий, а при ручном зуме приходится двигать
              горизонтальную прокрутку. Кнопка зависит только от режима колонок:
              предпросмотр ссылок к ней отношения не имеет, а прятать её оттого,
              что включён другой режим, было только сбить с толку. */}
          {settings.viewer.columnZoom && (
            <IconButton
              icon={<Columns2 className="h-4 w-4" />}
              label={t('shell.statusBar.fitColumn')}
              size="sm"
              active={view.columnFit}
              disabled={!active?.info}
              onClick={() => view.requestColumnFit()}
            />
          )}
        </div>

        <div className="flex items-center gap-0.5 rounded-md border border-line p-0.5">
          {LAYOUTS.map((item) => {
            const Icon = item.icon;
            return (
              <Tooltip key={item.id} label={t(item.label)}>
              <button
                type="button"
                aria-label={t(item.label)}
                aria-pressed={view.layout === item.id}
                onClick={() => view.setLayout(item.id)}
                className={clsx(
                  'rounded p-1 transition-colors',
                  view.layout === item.id
                    ? 'bg-accent-soft text-accent-soft-fg'
                    : 'text-muted hover:bg-raised',
                )}
              >
                <Icon className="h-4 w-4" />
              </button>
            </Tooltip>
            );
          })}
        </div>

        {/* Режим чтения: полноэкранный, ночной и поворот вида. Отдельной
            группой — эти три кнопки включают то, что человек делает, когда
            читает, а не когда правит файл. */}
        <div className="flex items-center gap-0.5 rounded-md border border-line p-0.5">
          <IconButton
            icon={<Expand className="h-4 w-4" />}
            label={t('shell.statusBar.readingMode')}
            size="sm"
            active={view.readingMode}
            onClick={() => view.setReadingMode(!view.readingMode)}
          />
          <IconButton
            icon={view.nightMode ? <Sun className="h-4 w-4" /> : <Moon className="h-4 w-4" />}
            label={view.nightMode ? t('shell.statusBar.lightMode') : t('shell.statusBar.nightMode')}
            size="sm"
            active={view.nightMode}
            onClick={() => view.setNightMode(!view.nightMode)}
          />
          <IconButton
            icon={<RotateCcw className="h-4 w-4" />}
            label={t('shell.statusBar.rotateLeft')}
            size="sm"
            // Знак поворота — в подсветке кнопки: обе горели всегда, и по
            // этому нельзя было понять, в какую сторону повёрнут вид.
            active={view.viewRotation === 270}
            onClick={() => view.rotateView(-90)}
          />
          <IconButton
            icon={<RotateCw className="h-4 w-4" />}
            label={t('shell.statusBar.rotateRight')}
            size="sm"
            active={view.viewRotation === 90}
            onClick={() => view.rotateView(90)}
          />
        </div>

        {active?.info && (
          <span className="hidden text-faint xl:inline">
            {formatBytes(active.info.sizeBytes)}
          </span>
        )}

        {/* Движок: зелёная точка «всё в порядке» — это сообщение о том, что
            ничего не случилось. Её убрали: она занимала место в самом
            правом углу и стоила внимания каждый день. Красный сигнал
            остался — он и нужен. */}
        {pdfiumReady === false && (
          <Tooltip label={t('shell.statusBar.engineMissingHint')}>
            <span className="flex items-center gap-1 text-danger-fg">
              <span className="h-1.5 w-1.5 rounded-full bg-danger" />
              {t('shell.statusBar.engineUnavailable')}
            </span>
          </Tooltip>
        )}
      </div>
    </footer>
  );
}
