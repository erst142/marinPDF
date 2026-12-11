/**
 * Инструменты вкладки «Страницы»: объединение, разделение, извлечение,
 * удаление и поворот страниц.
 *
 * Перестановки здесь нет: страницы переставляют перетаскиванием в панели
 * эскизов слева (`LeftSidebar`), у любого открытого документа.
 */

import clsx from 'clsx';
import {
  ArrowDown,
  ArrowUp,
  Combine,
  Files,
  FolderOpen,
  GripVertical,
  Plus,
  RotateCw,
  Scissors,
  Trash2,
  X,
} from 'lucide-react';
import { useEffect, useMemo, useState } from 'react';

import * as api from '../../api/client';
import type { OpOutcome, OutputImageFormat, SplitMode } from '../../api/types';
import { useStore } from '../../app/store';
import { useView } from '../../app/view';
import type { Translate } from '../../lang/core';
import { useLang } from '../../lang/react';
import {
  Button,
  Callout,
  Checkbox,
  EmptyState,
  Field,
  IconButton,
  NumberInput,
  PageScopePicker,
  Section,
  Segmented,
  TextArea,
  TextInput,
  formatBytes,
  pages as pagesLabel,
  scopeToSpec,
  type PageScope,
} from '../ui';
import { OutcomeSummary, ToolPanel, actionKey, baseName, sourceOf, useOperation } from './common';

interface ToolProps {
  onClose: () => void;
}

// ---------------------------------------------------------------------------
// Объединение
// ---------------------------------------------------------------------------

/**
 * Сколько страниц в исходнике. Ответ ядра приходит не мгновенно, а файл,
 * закрытый паролем, без пароля не прочитать вовсе — поэтому у числа четыре
 * состояния, а не «число или ничего».
 */
type PageCount =
  | { status: 'loading' }
  | { status: 'ready'; count: number }
  | { status: 'locked' }
  | { status: 'failed' };

interface MergeEntry {
  path: string;
  pages: string;
  password: string;
  sizeBytes: number;
  pageCount: PageCount;
}

/** Спрашивает число страниц у ядра и не бросает ошибку: список слияния остаётся рабочим и без числа. */
async function fetchPageCount(path: string, password: string): Promise<PageCount> {
  try {
    const info = await api.documentInfo({ path, password: password || null });
    return { status: 'ready', count: info.pageCount };
  } catch (error) {
    // Зашифрованный файл без пароля — не поломка: человек допечатает пароль, и мы спросим ещё раз.
    if (error instanceof api.CoreFailure && error.needsPassword) return { status: 'locked' };
    return { status: 'failed' };
  }
}

/** Подпись рядом с размером файла. */
function pageCountLabel(state: PageCount, t: Translate): string {
  switch (state.status) {
    case 'ready':
      return pagesLabel(state.count);
    case 'loading':
      return t('tools.organize.counting');
    case 'locked':
      return t('tools.organize.needsPassword');
    case 'failed':
      return t('tools.organize.countUnknown');
  }
}

/**
 * Превью флажка «Добавить закладки»: слева список закладок готового файла,
 * справа лист без единой пометки. Закладка — пункт оглавления, а не рисунок
 * на странице; показать это схемой проще, чем объяснить словами.
 */
function BookmarkPreview({ active }: { active: boolean }) {
   const { t } = useLang();
  return (
    <svg
      viewBox="0 0 132 84"
      role="img"
      aria-label={t('tools.organize.bookmarkPreview')}
      className={clsx('h-[84px] w-[132px] shrink-0 transition-opacity', !active && 'opacity-40')}
    >
      {/* Окно просмотрщика и граница панели закладок. */}
      <rect
        x="0.5"
        y="0.5"
        width="131"
        height="83"
        rx="6"
        fill="none"
        stroke="currentColor"
        className="text-line-mid"
      />
      <line x1="46" y1="1" x2="46" y2="83" stroke="currentColor" className="text-line-mid" />
      {/* Первая закладка выбрана: с неё переходят к началу файла. Стрелка упирается в край листа, а не в его содержимое. */}
      <g fill="currentColor" stroke="currentColor" className="text-accent-soft-fg">
        <path d="M7 10h6v9l-3-2.2-3 2.2z" stroke="none" />
        <line x1="17" y1="14.5" x2="36" y2="14.5" strokeWidth="2" strokeLinecap="round" />
        <path
          d="M41 14.5h14M51 10.5l4 4-4 4"
          fill="none"
          strokeWidth="1.5"
          strokeLinecap="round"
          strokeLinejoin="round"
        />
      </g>
      {/* Остальные закладки — пункты того же списка. */}
      <g fill="currentColor" stroke="currentColor" className="text-faint">
        <path d="M7 26h6v9l-3-2.2-3 2.2z" stroke="none" />
        <line x1="17" y1="30.5" x2="38" y2="30.5" strokeWidth="2" strokeLinecap="round" />
        <path d="M7 42h6v9l-3-2.2-3 2.2z" stroke="none" />
        <line x1="17" y1="46.5" x2="32" y2="46.5" strokeWidth="2" strokeLinecap="round" />
      </g>
      {/* Страница: обычный текст, ни одной пометки закладки. */}
      <rect
        x="58"
        y="9"
        width="62"
        height="66"
        rx="2"
        fill="none"
        stroke="currentColor"
        className="text-line-mid"
      />
      <g stroke="currentColor" strokeWidth="2" strokeLinecap="round" className="text-faint">
        <line x1="64" y1="20" x2="114" y2="20" />
        <line x1="64" y1="28" x2="110" y2="28" />
        <line x1="64" y1="36" x2="114" y2="36" />
        <line x1="64" y1="44" x2="98" y2="44" />
        <line x1="64" y1="52" x2="112" y2="52" />
        <line x1="64" y1="60" x2="104" y2="60" />
        <line x1="64" y1="68" x2="82" y2="68" />
      </g>
    </svg>
  );
}

export function MergeTool({ onClose }: ToolProps) {
   const { t } = useLang();
  const { documents, notify } = useStore();
  const operation = useOperation<OpOutcome>();
  const [entries, setEntries] = useState<MergeEntry[]>([]);
  const [addBookmarks, setAddBookmarks] = useState(true);
  const [dragIndex, setDragIndex] = useState<number | null>(null);

  // Стартуем с уже открытых документов — чаще всего объединяют именно их.
  useEffect(() => {
    if (entries.length === 0 && documents.length > 0) {
      setEntries(
        documents
          .filter((doc) => doc.info)
          .map((doc): MergeEntry => ({
            path: doc.path,
            pages: '',
            password: doc.password ?? '',
            sizeBytes: doc.info?.sizeBytes ?? 0,
            // Число страниц открытого документа уже известно: ядро отдало его при открытии.
            pageCount: { status: 'ready', count: doc.info?.pageCount ?? 0 },
          })),
      );
    }
    // Заполняем один раз при открытии панели.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  /**
   * Записывает число страниц в строку, если пароль с тех пор не менялся:
   * ответ на устаревший пароль показывать нельзя.
   */
  const applyPageCount = (path: string, password: string, pageCount: PageCount) => {
    setEntries((current) =>
      current.map((entry) =>
        entry.path === path && entry.password === password ? { ...entry, pageCount } : entry,
      ),
    );
  };

  /** Пароль допечатали — число страниц закрытого файла можно спросить заново. */
  const refreshPageCount = (index: number) => {
    const entry = entries[index];
    if (!entry || entry.pageCount.status === 'ready') return;
    const { path, password } = entry;
    setEntries((current) =>
      current.map((item, i) =>
        i === index ? { ...item, pageCount: { status: 'loading' } } : item,
      ),
    );
    void fetchPageCount(path, password).then((pageCount) =>
      applyPageCount(path, password, pageCount),
    );
  };

  const addFiles = async () => {
    const picked = await api.pickFiles([api.PDF_FILTER], true);
    if (!picked.length) return;
    const stats = await Promise.all(picked.map((path) => api.fileStat(path)));
    setEntries((current) => [
      ...current,
      ...stats.map(
        (stat): MergeEntry => ({
          path: stat.path,
          pages: '',
          password: '',
          sizeBytes: stat.sizeBytes,
          pageCount: { status: 'loading' },
        }),
      ),
    ]);
    // Число страниц считается дольше размера файла: строки уже в списке, а число догоняет их.
    void Promise.all(
      stats.map(async (stat) => {
        applyPageCount(stat.path, '', await fetchPageCount(stat.path, ''));
      }),
    );
  };

  const move = (from: number, to: number) => {
    if (to < 0 || to >= entries.length) return;
    setEntries((current) => {
      const next = [...current];
      const [item] = next.splice(from, 1);
      next.splice(to, 0, item);
      return next;
    });
  };

  const update = (index: number, change: Partial<MergeEntry>) => {
    setEntries((current) =>
      current.map((entry, i) => (i === index ? { ...entry, ...change } : entry)),
    );
  };

  const totalSize = entries.reduce((sum, entry) => sum + entry.sizeBytes, 0);

  const run = async () => {
    if (entries.length < 2) return;
    const output = await api.pickSavePath(
      await api.suggestOutput(entries[0].path, 'объединено', 'pdf'), // lang-allow: суффикс имени выходного файла
    );
    if (!output) return;

    const outcome = await operation.run(() =>
      api.mergeDocuments(
        entries.map((entry) => ({
          path: entry.path,
          pages: entry.pages.trim() || null,
          password: entry.password || null,
        })),
        { addBookmarks },
        output,
      ),
    );
    if (outcome) {
      notify({
        kind: 'success',
        title: t('tools.organize.mergedTitle'),
        detail: t('tools.organize.mergedDetail', { pages: pagesLabel(outcome.pageCount), size: formatBytes(outcome.sizeBytes) }),
        outputs: outcome.outputs,
      });
    }
  };

  return (
    <ToolPanel
      wide
      title="tools.organize.merge.title"
      description="tools.organize.merge.description"
      icon={<Combine className="h-3.5 w-3.5" />}
      operation={operation}
      onRun={run}
      onClose={onClose}
      runLabel={actionKey('merge')}
      disabled={entries.length < 2}
    >
      <div className="space-y-4">
        {operation.result && <OutcomeSummary outcome={operation.result} />}

        <div className="flex items-center justify-between gap-2">
          <p className="text-xs text-muted">
            {entries.length > 0
              ? t('tools.organize.listSummary', { count: entries.length, size: formatBytes(totalSize) })
              : t('tools.common.emptyList')}
          </p>
          <Button icon={<Plus className="h-3.5 w-3.5" />} onClick={addFiles}>
            {t('tools.organize.addFiles')}
          </Button>
        </div>

        {entries.length === 0 ? (
          <EmptyState
            icon={<Files className="h-5 w-5" />}
            title={t('tools.common.emptyList')}
            description={t('tools.organize.merge.emptyDescription')}
          />
        ) : (
          <ul className="space-y-2">
            {entries.map((entry, index) => (
              <li
                key={`${entry.path}-${index}`}
                draggable
                onDragStart={() => setDragIndex(index)}
                onDragOver={(event) => event.preventDefault()}
                onDrop={() => {
                  if (dragIndex !== null && dragIndex !== index) move(dragIndex, index);
                  setDragIndex(null);
                }}
                className={clsx(
                  'flex items-start gap-3 rounded-xl border p-3 transition-colors',
                  dragIndex === index
                    ? 'border-accent-line bg-accent-soft'
                    : 'border-line bg-base',
                )}
              >
                <GripVertical className="mt-1 h-4 w-4 shrink-0 cursor-grab text-faint" />

                <div className="min-w-0 flex-1 space-y-2">
                  <div className="flex items-baseline gap-2">
                    <span className="shrink-0 text-xs tabular-nums text-faint">
                      {index + 1}
                    </span>
                    <span className="truncate text-xs font-medium text-primary" title={entry.path}>
                      {baseName(entry.path)}
                    </span>
                    <span className="ml-auto flex shrink-0 items-baseline gap-1 text-[11px]">
                      <span className="text-faint">{formatBytes(entry.sizeBytes)}</span>
                      <span className="text-muted">· {pageCountLabel(entry.pageCount, t)}</span>
                    </span>
                  </div>

                  <div className="grid grid-cols-2 gap-2">
                    <TextInput
                      value={entry.pages}
                      onChange={(value) => update(index, { pages: value })}
                      placeholder={
                        entry.pageCount.status === 'ready'
                          ? t('tools.organize.pagesAllWithCount', { count: entry.pageCount.count })
                          : t('tools.organize.pagesAll')
                      }
                      monospace
                    />
                    {/* Ушли из поля пароля — переспрашиваем число страниц: до тех пор файл мог быть закрыт. */}
                    <div onBlur={() => refreshPageCount(index)}>
                      <TextInput
                        value={entry.password}
                        onChange={(value) => update(index, { password: value })}
                        placeholder={t('tools.organize.passwordHint')}
                        type="password"
                      />
                    </div>
                  </div>
                </div>

                <div className="flex shrink-0 flex-col gap-1">
                  <IconButton
                    size="sm"
                    icon={<ArrowUp className="h-4 w-4" />}
                    label={t('tools.common.moveUp')}
                    disabled={index === 0}
                    onClick={() => move(index, index - 1)}
                  />
                  <IconButton
                    size="sm"
                    icon={<ArrowDown className="h-4 w-4" />}
                    label={t('tools.common.moveDown')}
                    disabled={index === entries.length - 1}
                    onClick={() => move(index, index + 1)}
                  />
                  <IconButton
                    size="sm"
                    icon={<X className="h-4 w-4" />}
                    label={t('common.remove')}
                    className="hover:bg-danger-soft hover:text-danger-fg"
                    onClick={() => setEntries((c) => c.filter((_, i) => i !== index))}
                  />
                </div>
              </li>
            ))}
          </ul>
        )}

        <div className="flex items-start gap-3">
          <div className="min-w-0 flex-1">
            <Checkbox
              checked={addBookmarks}
              onChange={setAddBookmarks}
              label={t('tools.organize.addBookmarks')}
              hint={t('tools.organize.addBookmarksHint')}
            />
          </div>
          <BookmarkPreview active={addBookmarks} />
        </div>
      </div>
    </ToolPanel>
  );
}

// ---------------------------------------------------------------------------
// Разделение
// ---------------------------------------------------------------------------

type SplitKind = 'individual' | 'every-n' | 'ranges' | 'after-pages';

export function SplitTool({ onClose }: ToolProps) {
   const { t } = useLang();
  const { active, notify } = useStore();
  const operation = useOperation<OpOutcome>();
  const [kind, setKind] = useState<SplitKind>('ranges');
  const [size, setSize] = useState(2);
  const [ranges, setRanges] = useState('1-3\n4-6');
  const [cutPoints, setCutPoints] = useState('');
  const [outputDir, setOutputDir] = useState('');

  // Число страниц — и до проверки ниже: `useMemo` обязан вызываться всегда,
  // иначе порядок хуков ломается, когда документ закрывают (React падает с
  // «отрисовано меньше хуков, чем в прошлый раз»).
  const total = active?.info?.pageCount ?? 0;

  const expectedFiles = useMemo(() => {
    switch (kind) {
      case 'individual':
        return total;
      case 'every-n':
        return Math.ceil(total / Math.max(size, 1));
      case 'ranges':
        return ranges.split('\n').filter((line) => line.trim()).length;
      case 'after-pages':
        return cutPoints.split(/[,;]/).filter((part) => part.trim()).length + 1;
    }
  }, [kind, size, ranges, cutPoints, total]);

  // Документа нет — панели нечего показывать.
  if (!active?.info) return null;

  const run = async () => {
    let mode: SplitMode;
    switch (kind) {
      case 'individual':
        mode = { mode: 'individual' };
        break;
      case 'every-n':
        mode = { mode: 'every-n', size: Math.max(size, 1) };
        break;
      case 'ranges':
        mode = {
          mode: 'ranges',
          ranges: ranges
            .split('\n')
            .map((line) => line.trim())
            .filter(Boolean),
        };
        break;
      case 'after-pages':
        mode = { mode: 'after-pages', pages: cutPoints };
        break;
    }

    const outcome = await operation.run(() =>
      api.splitDocument(sourceOf(active), mode, outputDir || undefined),
    );
    if (outcome) {
      notify({
        kind: 'success',
        title: t('tools.organize.filesCreated', { count: outcome.outputs.length }),
        outputs: outcome.outputs,
      });
    }
  };

  return (
    <ToolPanel
      title="tools.organize.split.title"
      description={t('tools.organize.split.description', { pages: pagesLabel(total) })}
      icon={<Scissors className="h-3.5 w-3.5" />}
      operation={operation}
      onRun={run}
      onClose={onClose}
      runLabel={actionKey('split')}
    >
      <div className="space-y-5">
        {operation.result && <OutcomeSummary outcome={operation.result} />}

        <Section title={t('tools.organize.splitMethod')}>
          <Segmented
            value={kind}
            onChange={setKind}
            options={[
              { value: 'ranges', label: t('tools.organize.splitMode.ranges') },
              { value: 'every-n', label: t('tools.organize.splitMode.everyN') },
              { value: 'after-pages', label: t('tools.organize.splitMode.cuts') },
              { value: 'individual', label: t('tools.organize.splitMode.individual') },
            ]}
          />
        </Section>

        {kind === 'ranges' && (
          <Field
            label={t('tools.organize.rangesLabel')}
            hint={t('tools.organize.rangesHint')}
          >
            <TextArea
              value={ranges}
              onChange={setRanges}
              rows={5}
              monospace
            />
          </Field>
        )}

        {kind === 'every-n' && (
          <Field label={t('tools.organize.pagesPerFile')}>
            <NumberInput value={size} onChange={setSize} min={1} max={total} suffix={t('dialogs.print.page.other')} />
          </Field>
        )}

        {kind === 'after-pages' && (
          <Field
            label={t('tools.organize.cutPoints')}
            hint={t('tools.organize.cutPointsHint')}
          >
            <TextInput value={cutPoints} onChange={setCutPoints} placeholder="3,7" monospace />
          </Field>
        )}

        <Field label={t('tools.organize.outputFolder')} hint={t('tools.organize.outputFolderHint')}>
          <div className="flex gap-2">
            <TextInput value={outputDir} onChange={setOutputDir} placeholder={t('tools.organize.nearSource')} />
            <Button
              icon={<FolderOpen className="h-3.5 w-3.5" />}
              onClick={async () => {
                const dir = await api.pickDirectory(t('tools.organize.pickPartsDir'));
                if (dir) setOutputDir(dir);
              }}
            >
              {t('tools.common.browse')}
            </Button>
          </div>
        </Field>

        <Callout>{t('tools.organize.willCreate', { count: expectedFiles })}</Callout>
      </div>
    </ToolPanel>
  );
}

// ---------------------------------------------------------------------------
// Извлечь / удалить страницы
// ---------------------------------------------------------------------------

export function PageSelectionTool({
  onClose,
  action,
}: ToolProps & { action: 'extract' | 'delete' }) {
   const { t } = useLang();
  const { active, notify, editInPlace } = useStore();
  const view = useView();
  const operation = useOperation<boolean>();
  // Область берётся из выделения в панели эскизов: пользователь уже ткнул в
  // нужные страницы, переписывать их номера руками — обидно. Когда не выделено
  // ничего, начинаем с текущей: «весь документ» по умолчанию у удаления
  // означало бы предложение стереть всё.
  const [scope, setScope] = useState<PageScope>(() =>
    view.selection.length > 0 ? 'selected' : 'current',
  );
  const [custom, setCustom] = useState('');
  const currentPage = view.page;
  const range = scopeToSpec(scope, { currentPage, selection: view.selection, custom });
  // Формат извлечения. PDF — по умолчанию; картинки нужны, когда страницу
  // вставляют в презентацию или письмо, и просить ради этого отдельный
  // «Конвертировать в изображения» — лишний круг.
  const [format, setFormat] = useState<'pdf' | OutputImageFormat>('pdf');
  // Разрешение растеризации. 200 — компромисс: читаемо на экране и пригодно
  // для печати, а страница не превращается в мегабайты.
  const [dpi, setDpi] = useState('200');
  // Качество и обесцвечивание переехали сюда из отдельной панели «В картинки»,
  // когда две двери в одну комнату свели в одну. Качество имеет смысл только
  // для форматов с потерями — у PNG и TIFF его нет.
  const [quality, setQuality] = useState('88');
  const [grayscale, setGrayscale] = useState(false);

  if (!active?.info) return null;
  const isExtract = action === 'extract';

  const removePages = async () => {
    const done = await operation.run(() =>
      editInPlace(active, t('tools.organize.deleteOp'), (source, output) =>
        api.deletePages(source, range, output),
      ),
    );
    if (done) {
      notify({
        kind: 'success',
        title: t('tools.organize.deletedTitle', { range }),
        detail: t('tools.common.saveToApply'),
      });
      onClose();
    }
  };

  const extract = async () => {
    if (format === 'pdf') {
      const output = await api.pickSavePath(
        await api.suggestOutput(active.originalPath, `страницы ${range}`, 'pdf'), // lang-allow: суффикс имени выходного файла
      );
      if (!output) return;
      const outcome = await operation.run(async () => {
        const result = await api.extractPages(sourceOf(active), range, output);
        notify({
          kind: 'success',
          title: t('tools.organize.extractedTitle'),
          detail: pagesLabel(result.pageCount),
          outputs: result.outputs,
        });
        return true;
      });
      if (outcome) onClose();
      return;
    }

    const dir = await api.pickDirectory(t('tools.organize.pickImagesDir'));
    if (!dir) return;
    const outcome = await operation.run(async () => {
      const result = await api.pdfToImages(
        sourceOf(active),
        {
          pages: range,
          format,
          dpi: Number(dpi),
          quality: Number(quality),
          grayscale,
        },
        dir,
      );
      notify({
        kind: 'success',
        title: t('tools.organize.imagesSaved', { count: result.outputs.length }),
        detail: t('tools.organize.imageFormatDetail', { format: format.toUpperCase(), dpi }),
        outputs: result.outputs,
      });
      return true;
    });
    if (outcome) onClose();
  };

  const run = () => void (isExtract ? extract() : removePages());

  return (
    <ToolPanel
      title={isExtract ? t('tools.organize.extract.title') : t('tools.organize.delete.title')}
      description={
        isExtract
          ? t('tools.organize.extract.description')
          : t('tools.organize.delete.description')
      }
      icon={
        isExtract ? (
          <Files className="h-3.5 w-3.5" />
        ) : (
          <Trash2 className="h-3.5 w-3.5" />
        )
      }
      operation={operation}
      onRun={run}
      onClose={onClose}
      runLabel={isExtract ? actionKey('extract') : actionKey('delete-pages')}
      disabled={!range.trim()}
    >
      <div className="space-y-4">
        <PageScopePicker
          scope={scope}
          onScopeChange={setScope}
          custom={custom}
          onCustomChange={setCustom}
          currentPage={currentPage}
          selection={view.selection}
          totalPages={active.info.pageCount}
        />

        {isExtract && (
          <>
            <Section title={t('tools.organize.extractFormatSection')}>
              <Segmented
                value={format}
                onChange={setFormat}
                options={[
                  { value: 'pdf', label: 'PDF', hint: t('tools.organize.formatHint.pdf') },
                  { value: 'png', label: 'PNG', hint: t('tools.organize.formatHint.png') },
                  { value: 'jpeg', label: 'JPEG', hint: t('tools.organize.formatHint.jpeg') },
                  { value: 'webp', label: 'WebP', hint: t('tools.organize.formatHint.webp') },
                  { value: 'tiff', label: 'TIFF', hint: t('tools.organize.formatHint.tiff') },
                ]}
              />
            </Section>

            {/* Разрешение имеет смысл только для растра: в PDF страница
                остаётся векторной, и «точки на дюйм» ей нечего значить. */}
            {format !== 'pdf' && (
              <Section title={t('tools.organize.resolutionSection')}>
                <p className="mb-2 text-[11px] leading-relaxed text-muted">
                  {t('tools.organize.resolutionHint')}
                </p>
                <Segmented
                  value={dpi}
                  onChange={setDpi}
                  options={[
                    { value: '96', label: '96', hint: t('tools.organize.dpiHint.96') },
                    { value: '150', label: '150', hint: t('tools.organize.dpiHint.150') },
                    { value: '200', label: '200', hint: t('tools.organize.dpiHint.200') },
                    { value: '300', label: '300', hint: t('tools.organize.dpiHint.300') },
                    { value: '600', label: '600', hint: t('tools.organize.dpiHint.600') },
                  ]}
                />
              </Section>
            )}

            {(format === 'jpeg' || format === 'webp') && (
              <Section title={t('tools.organize.qualitySection')}>
                <Segmented
                  value={quality}
                  onChange={setQuality}
                  options={[
                    { value: '70', label: '70', hint: t('tools.organize.qualityHint.70') },
                    { value: '88', label: '88', hint: t('tools.organize.qualityHint.88') },
                    { value: '96', label: '96', hint: t('tools.organize.qualityHint.96') },
                  ]}
                />
              </Section>
            )}

            {format !== 'pdf' && (
              <Section title={t('tools.organize.colorSection')}>
                <Checkbox
                  checked={grayscale}
                  onChange={setGrayscale}
                  label={t('tools.organize.grayscale')}
                  hint={t('tools.organize.grayscaleHint')}
                />
              </Section>
            )}
          </>
        )}

        {!isExtract && (
          <Callout kind="warning">
            {t('tools.common.saveToApplyWarning')}
          </Callout>
        )}
      </div>
    </ToolPanel>
  );
}

// ---------------------------------------------------------------------------
// Поворот
// ---------------------------------------------------------------------------

export function RotateTool({ onClose }: ToolProps) {
   const { t } = useLang();
  const { active, notify, editInPlace } = useStore();
  const view = useView();
  const operation = useOperation<boolean>();
  // Как и у извлечения: отмеченные в эскизах страницы важнее умолчания.
  const [scope, setScope] = useState<PageScope>(() =>
    view.selection.length > 0 ? 'selected' : 'all',
  );
  const [custom, setCustom] = useState('');
  const [angle, setAngle] = useState<'90' | '180' | '270'>('90');
  const range = scopeToSpec(scope, {
    currentPage: view.page,
    selection: view.selection,
    custom,
  });

  if (!active?.info) return null;

  const run = async () => {
    const done = await operation.run(() =>
      editInPlace(active, t('tools.organize.rotateOp'), (source, output) =>
        api.rotatePages(source, Number(angle), range, 'relative', output),
      ),
    );
    if (done) {
      notify({
        kind: 'success',
        title: t('tools.organize.rotatedTitle'),
        detail: t('tools.common.saveToApply'),
      });
      onClose();
    }
  };

  return (
    <ToolPanel
      title="tools.organize.rotate.title"
      description="tools.organize.rotate.description"
      icon={<RotateCw className="h-3.5 w-3.5" />}
      operation={operation}
      onRun={run}
      onClose={onClose}
      runLabel={actionKey('rotate')}
      // «Выделенные» без выделения означало бы «весь документ» — а это
      // совсем не то, что выбрал человек.
      disabled={scope === 'selected' && view.selection.length === 0}
    >
      <div className="space-y-4">
        <Section title={t('tools.organize.angleSection')}>
          <Segmented
            value={angle}
            onChange={setAngle}
            options={[
              { value: '90', label: t('tools.organize.angle.cw90') },
              { value: '180', label: '180°' },
              { value: '270', label: t('tools.organize.angle.ccw90') },
            ]}
          />
        </Section>

        <PageScopePicker
          scope={scope}
          onScopeChange={setScope}
          custom={custom}
          onCustomChange={setCustom}
          currentPage={view.page}
          selection={view.selection}
          totalPages={active.info.pageCount}
        />
      </div>
    </ToolPanel>
  );
}
