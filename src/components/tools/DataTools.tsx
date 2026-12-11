/**
 * Инструменты вкладки «Данные»: извлечение таблиц и сравнение версий.
 */

import clsx from 'clsx';
import {
  ArrowLeftRight,
  FileDown,
  FolderOpen,
  Minus,
  Plus,
  Square,
  Table,
} from 'lucide-react';
import { useState } from 'react';

import * as api from '../../api/client';
import type {
  ColumnKind,
  DiffReport,
  ExtractedTable,
  PageDiff,
  TableExportReport,
  TableFormat,
} from '../../api/types';
import { useOpProgress } from '../../app/opprogress';
import { useStore } from '../../app/store';
import type { MessageKey } from '../../lang/areas';
import { useLang } from '../../lang/react';
import {
  Badge,
  Button,
  Callout,
  Checkbox,
  DataRow,
  EmptyState,
  Field,
  NumberInput,
  PageRangeInput,
  ProgressBar,
  Section,
  Segmented,
  Select,
  TextInput,
  formatDuration,
} from '../ui';
import { RevealButton, ToolPanel, actionKey, baseName, sourceOf, useJob, useOperation } from './common';

interface ToolProps {
  onClose: () => void;
}

// ---------------------------------------------------------------------------
// Таблицы
// ---------------------------------------------------------------------------

const KIND_LABEL: Record<ColumnKind, MessageKey> = {
  text: 'tools.data.kind.text',
  number: 'tools.data.kind.number',
  currency: 'tools.data.kind.currency',
  percent: 'tools.data.kind.percent',
  date: 'tools.data.kind.date',
};

const KIND_TONE: Record<ColumnKind, 'neutral' | 'blue' | 'green' | 'amber'> = {
  text: 'neutral',
  number: 'blue',
  currency: 'green',
  percent: 'amber',
  date: 'blue',
};

export function TablesTool({ onClose }: ToolProps) {
   const { t } = useLang();
  const { active, notify } = useStore();
  const scan = useOperation<ExtractedTable[]>();
  const save = useOperation<TableExportReport>();
  // Поиск и выгрузка — два разных задания: у каждого свой номер, своя шкала
  // и своя кнопка «Остановить».
  const scanJob = useJob();
  const saveJob = useJob();
  const scanProgress = useOpProgress('tables', scan.running, scanJob.id);
  const saveProgress = useOpProgress('tables', save.running, saveJob.id);
  const [range, setRange] = useState('');
  const [method, setMethod] = useState<'auto' | 'lattice' | 'stream'>('auto');
  const [firstRowIsHeader, setFirstRowIsHeader] = useState(true);
  const [minColumns, setMinColumns] = useState(2);
  const [minRows, setMinRows] = useState(2);
  // Минимум столбцов и строк по умолчанию не задают вручную: ядро подбирает его
  // по найденной сетке страницы.
  const [minMode, setMinMode] = useState<'auto' | 'manual'>('auto');
  const [format, setFormat] = useState<TableFormat>('csv');
  // Формат для русского Excel: UTF-8 с BOM и разделитель «;». Без BOM
  // Excel считает разделителем запятую, и русский текст рассыпается по
  // столбцам. Включено по умолчанию: чаще файл открывают именно в нём.
  const [excel, setExcel] = useState(true);
  const [selectedTable, setSelectedTable] = useState(0);

  if (!active?.info) return null;

  const options = {
    pages: range || null,
    method: method === 'auto' ? null : method,
    firstRowIsHeader,
    minColumns: minMode === 'manual' ? minColumns : null,
    minRows: minMode === 'manual' ? minRows : null,
  };

  const doScan = async () => {
    const jobId = scanJob.begin();
    const tables = await scan.run(() => api.extractTables(sourceOf(active), options, jobId));
    scanJob.end();
    setSelectedTable(0);
    if (tables) {
      notify({
        kind: tables.length ? 'info' : 'error',
        title: tables.length
          ? t('tools.data.tablesRecognized', { count: tables.length })
          : t('tools.data.noTables'),
        detail: tables.length
          ? undefined
          : t('tools.data.tryManual'),
      });
    }
  };

  const doExport = async () => {
    const dir = await api.pickDirectory(t('tools.data.pickTablesDir'));
    if (!dir) return;
    const jobId = saveJob.begin();
    const report = await save.run(() =>
      api.exportTables(sourceOf(active), options, format, dir, excel, jobId),
    );
    saveJob.end();
    if (report) {
      notify({
        kind: 'success',
        title: t('tools.data.filesSaved', { count: report.outputs.length }),
        outputs: report.outputs,
      });
    }
  };

  const table = scan.result?.[selectedTable];

  return (
    <ToolPanel
      wide
      title={t('catalog.action.tables')}
      description={t('tools.data.tablesDescription')}
      icon={<Table className="h-3.5 w-3.5" />}
      operation={scan}
      onRun={doScan}
      onClose={onClose}
      onStop={scanJob.stop}
      stopping={scanJob.stopping}
      progress={scanProgress}
      runLabel={actionKey('tables')}
      // Пока выгружаем найденное, второй поиск не запускаем.
      disabled={save.running}
    >
      <div className="space-y-5">
        {save.result && (
          <div className="space-y-2 rounded-xl border border-success-line bg-success-soft p-4">
            <p className="text-sm font-semibold text-success-fg">
              {t('tools.data.tablesSaved', { count: save.result.tablesFound })}
            </p>
            <RevealButton path={save.result.outputs[0]} />
          </div>
        )}

        {/* Выгрузка — отдельная операция, и панель показывает ошибку только
            своей. Ошибку сохранения показываем здесь, иначе она уедет в
            уведомление и пропадёт. */}
        {save.error && (
          <Callout kind="danger" title={t('tools.data.saveFailedTitle')}>
            {save.error}
          </Callout>
        )}

        {/* Отмена — не сбой: спокойно говорим, что работа остановлена, и
            не показываем ни ошибки, ни уведомления об успехе. */}
        {save.cancelled && !save.running && (
          <Callout kind="info" title={t('tools.common.operationStopped')}>
            <p>{t('tools.data.exportCancelled')}</p>
          </Callout>
        )}

        <div className="grid grid-cols-2 gap-3">
          <Field label={t('tools.data.method')}>
            <Select
              value={method}
              onChange={setMethod}
              options={[
                { value: 'auto', label: t('tools.data.auto') },
                { value: 'lattice', label: t('tools.data.byLines') },
                { value: 'stream', label: t('tools.data.byGaps') },
              ]}
            />
          </Field>
          <Field label={t('tools.data.exportFormat')}>
            <Select
              value={format}
              onChange={setFormat}
              options={[
                { value: 'csv', label: t('tools.data.format.csv') },
                { value: 'json', label: 'JSON' },
                { value: 'numeric-json', label: t('tools.data.format.numericJson') },
              ]}
            />
          </Field>
        </div>

        <Field label={t('tools.data.minSize')}>
          <Segmented
            value={minMode}
            onChange={setMinMode}
            options={[
              { value: 'auto', label: t('common.auto') },
              { value: 'manual', label: t('tools.data.manual') },
            ]}
          />
        </Field>

        <Checkbox
          checked={excel}
          onChange={setExcel}
          label={t('tools.data.excelFormat')}
          hint={t('tools.data.excelFormatHint')}
        />

        {minMode === 'auto' ? (
          <Callout>
            {t('tools.data.autoMinNote')}
          </Callout>
        ) : (
          <div className="grid grid-cols-2 gap-3">
            <Field label={t('tools.data.minColumns')}>
              <NumberInput value={minColumns} onChange={setMinColumns} min={1} max={20} />
            </Field>
            <Field label={t('tools.data.minRows')}>
              <NumberInput value={minRows} onChange={setMinRows} min={1} max={50} />
            </Field>
          </div>
        )}

        <Checkbox
          checked={firstRowIsHeader}
          onChange={setFirstRowIsHeader}
          label={t('tools.data.firstRowHeader')}
        />

        <PageRangeInput value={range} onChange={setRange} totalPages={active.info.pageCount} />

        {format === 'numeric-json' && (
          <Callout>
            {t('tools.data.numericJsonNote')}
          </Callout>
        )}

        {scan.result && scan.result.length === 0 && (
          <EmptyState
            icon={<Table className="h-5 w-5" />}
            title={t('tools.data.noTables')}
            description={t('tools.data.tryManual')}
          />
        )}

        {scan.result && scan.result.length > 0 && (
          <Section title={t('tools.data.preview')}>
            <div className="flex items-center justify-between gap-2">
              <p className="text-xs text-muted">{t('tools.data.foundTables', { count: scan.result.length })}</p>
              {save.running ? (
                <Button
                  variant="secondary"
                  icon={<Square className="h-3.5 w-3.5" />}
                  disabled={saveJob.stopping}
                  onClick={saveJob.stop}
                >
                  {saveJob.stopping ? t('tools.common.stopping') : t('tools.common.stop')}
                </Button>
              ) : (
                <Button
                  icon={<FileDown className="h-3.5 w-3.5" />}
                  disabled={!scan.result.length || scan.running}
                  onClick={doExport}
                >
                  {t('tools.data.saveTo')}
                </Button>
              )}
            </div>

            {save.running && saveProgress && (
              <ProgressBar value={saveProgress.value} label={saveProgress.label} />
            )}

            <div className="flex flex-wrap gap-1">
              {scan.result.map((item, index) => (
                <button
                  key={index}
                  type="button"
                  onClick={() => setSelectedTable(index)}
                  className={clsx(
                    'rounded-md px-2.5 py-1 text-[11px] font-medium transition-colors',
                    index === selectedTable
                      ? 'bg-accent-fill text-accent-fg'
                      : 'bg-panel text-secondary hover:bg-raised',
                  )}
                >
                  {t('tools.data.tableChip', { page: item.page, cols: item.columns.length, rows: item.rows.length })}
                </button>
              ))}
            </div>

            {table && (
              <div className="space-y-3">
                <div className="flex flex-wrap items-center gap-3 text-[11px] text-muted">
                  <span>
                    {t('tools.data.methodLabel', { method: table.method === 'lattice' ? t('tools.data.byLines') : t('tools.data.byGaps') })}
                  </span>
                  <span>{t('tools.data.confidence', { value: Math.round(table.confidence * 100) })}</span>
                  <span>
                    {t('tools.data.minimum', { cols: table.minColumns, rows: table.minRows })}
                    {minMode === 'auto' ? t('tools.data.autoPicked') : ''}
                  </span>
                </div>
                <ProgressBar value={table.confidence} />

                <div className="overflow-x-auto rounded-lg border border-line">
                  <table className="w-full text-[11px]">
                    <thead className="bg-base">
                      <tr>
                        {table.columns.map((column) => (
                          <th
                            key={column.index}
                            className="whitespace-nowrap px-2 py-1.5 text-left font-medium text-secondary"
                          >
                            <span className="flex items-center gap-1.5">
                              {column.header}
                              <Badge tone={KIND_TONE[column.kind]}>
                                {KIND_LABEL[column.kind]}
                              </Badge>
                            </span>
                          </th>
                        ))}
                      </tr>
                    </thead>
                    <tbody>
                      {table.rows.slice(0, 15).map((row, rowIndex) => (
                        <tr key={rowIndex} className="border-t border-line">
                          {row.map((cell, cellIndex) => (
                            <td
                              key={cellIndex}
                              className="max-w-[220px] truncate px-2 py-1 text-secondary"
                              title={cell}
                            >
                              {cell}
                            </td>
                          ))}
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>

                {table.rows.length > 15 && (
                  <p className="text-[11px] text-faint">
                    {t('tools.data.firstRows', { count: table.rows.length })}
                  </p>
                )}
              </div>
            )}
          </Section>
        )}
      </div>
    </ToolPanel>
  );
}

// ---------------------------------------------------------------------------
// Сравнение версий
// ---------------------------------------------------------------------------

export function DiffTool({ onClose }: ToolProps) {
   const { t } = useLang();
  const { active, documents, notify } = useStore();
  const operation = useOperation<DiffReport>();
  const job = useJob();
  const progress = useOpProgress('compare', operation.running, job.id);
  const [otherPath, setOtherPath] = useState(
    () => documents.find((doc) => doc.path !== active?.path)?.path ?? '',
  );
  const [visual, setVisual] = useState(true);
  const [ignoreCase, setIgnoreCase] = useState(false);
  const [dpi, setDpi] = useState(110);
  const [threshold, setThreshold] = useState(28);
  const [selectedPage, setSelectedPage] = useState(0);

  if (!active) return null;

  const run = async () => {
    if (!otherPath) return;
    const jobId = job.begin();
    const report = await operation.run(() =>
      api.compareDocuments(
        sourceOf(active),
        { path: otherPath, pages: null, password: null },
        {
          visual,
          dpi,
          pixelThreshold: threshold,
          ignoreCase,
          ignoreWhitespace: true,
          buildOverlay: visual,
        },
        jobId,
      ),
    );
    job.end();
    setSelectedPage(0);
    if (report) {
      notify({
        kind: 'info',
        title: t('tools.data.similarity', { value: Math.round(report.overallSimilarity * 100) }),
        detail: t('tools.data.diffDetail', { modified: report.pagesModified, added: report.wordsAdded, removed: report.wordsRemoved }),
      });
    }
  };

  const page: PageDiff | undefined = operation.result?.pages[selectedPage];

  const statusTone = (status: PageDiff['status']) =>
    ({
      identical: 'bg-panel text-muted',
      modified: 'bg-warning-soft text-warning-fg',
      added: 'bg-success-soft text-success-fg',
      removed: 'bg-danger-soft text-danger-fg',
    })[status];

  return (
    <ToolPanel
      wide
      title="tools.data.diff.title"
      description="tools.data.diff.description"
      icon={<ArrowLeftRight className="h-3.5 w-3.5" />}
      operation={operation}
      onRun={run}
      onClose={onClose}
      onStop={job.stop}
      stopping={job.stopping}
      progress={progress}
      runLabel={actionKey('diff')}
      disabled={!otherPath}
    >
      <div className="space-y-5">
        <Field label={t('tools.data.compareWith')}>
          <div className="flex gap-2">
            <TextInput value={otherPath} onChange={setOtherPath} placeholder={t('tools.data.pickSecondVersion')} />
            <Button
              icon={<FolderOpen className="h-3.5 w-3.5" />}
              onClick={async () => {
                const picked = await api.pickFiles([api.PDF_FILTER], false);
                if (picked[0]) setOtherPath(picked[0]);
              }}
            >
              {t('tools.common.browseEllipsis')}
            </Button>
          </div>
        </Field>

        <p className="text-[11px] text-muted">
          {t('tools.data.leftRight', { left: baseName(active.path), right: otherPath ? baseName(otherPath) : '—' })}
        </p>

        <div className="grid grid-cols-2 gap-3">
          <Checkbox
            checked={visual}
            onChange={setVisual}
            label={t('tools.data.pixelCompare')}
            hint={t('tools.data.pixelCompareHint')}
          />
          <Checkbox
            checked={ignoreCase}
            onChange={setIgnoreCase}
            label={t('tools.data.ignoreCase')}
          />
        </div>

        {visual && (
          <div className="grid grid-cols-2 gap-3">
            <Field label={t('tools.data.compareResolution')}>
              <NumberInput value={dpi} onChange={setDpi} min={72} max={300} step={10} suffix="dpi" />
            </Field>
            <Field label={t('tools.data.diffThreshold')} hint={t('tools.data.diffThresholdHint')}>
              <NumberInput value={threshold} onChange={setThreshold} min={4} max={120} />
            </Field>
          </div>
        )}

        {operation.result && (
          <>
            <Section title={t('tools.data.summary')}>
              <div className="rounded-xl border border-line bg-base p-4">
                <ProgressBar
                  value={operation.result.overallSimilarity}
                  label={t('tools.data.overallSimilarity')}
                />
                <div className="mt-3">
                  <DataRow label={t('tools.data.unchanged')} value={operation.result.pagesIdentical} />
                  <DataRow label={t('tools.data.modified')} value={operation.result.pagesModified} />
                  <DataRow label={t('tools.data.addedPages')} value={operation.result.pagesAdded} />
                  <DataRow label={t('tools.data.removedPages')} value={operation.result.pagesRemoved} />
                  <DataRow label={t('tools.data.wordsAdded')} value={operation.result.wordsAdded} />
                  <DataRow label={t('tools.data.wordsRemoved')} value={operation.result.wordsRemoved} />
                  <DataRow label={t('common.time')} value={formatDuration(operation.result.elapsedMs)} />
                </div>
              </div>
            </Section>

            <Section title={t('tools.data.pagesSection')}>
              <div className="flex flex-wrap gap-1">
                {operation.result.pages.map((item, index) => (
                  <button
                    key={index}
                    type="button"
                    onClick={() => setSelectedPage(index)}
                    className={clsx(
                      'rounded-md px-2 py-1 text-[11px] font-medium tabular-nums transition-colors',
                      index === selectedPage ? 'ring-2 ring-accent' : 'hover:opacity-80',
                      statusTone(item.status),
                    )}
                  >
                    {item.newPage ?? item.oldPage}
                  </button>
                ))}
              </div>
            </Section>

            {page && (
              <div className="grid grid-cols-2 gap-4">
                <div className="space-y-2">
                  <p className="flex items-center gap-1.5 text-[11px] font-semibold text-success-fg">
                    <Plus className="h-3.5 w-3.5" />
                    {t('tools.data.added', { count: page.added.length })}
                  </p>
                  {page.added.length === 0 ? (
                    <EmptyState
                      icon={<Plus className="h-5 w-5" />}
                      title={t('tools.data.nothingAdded')}
                    />
                  ) : (
                    <ul className="max-h-48 space-y-1 overflow-y-auto rounded-lg border border-success-line bg-success-soft p-2">
                      {page.added.map((mark, index) => (
                        <li key={index} className="text-[11px] leading-snug text-success-fg">
                          {mark.text}
                        </li>
                      ))}
                    </ul>
                  )}
                </div>

                <div className="space-y-2">
                  <p className="flex items-center gap-1.5 text-[11px] font-semibold text-danger-fg">
                    <Minus className="h-3.5 w-3.5" />
                    {t('tools.data.removed', { count: page.removed.length })}
                  </p>
                  {page.removed.length === 0 ? (
                    <EmptyState
                      icon={<Minus className="h-5 w-5" />}
                      title={t('tools.data.nothingRemoved')}
                    />
                  ) : (
                    <ul className="max-h-48 space-y-1 overflow-y-auto rounded-lg border border-danger-line bg-danger-soft p-2">
                      {page.removed.map((mark, index) => (
                        <li key={index} className="text-[11px] leading-snug text-danger-fg">
                          {mark.text}
                        </li>
                      ))}
                    </ul>
                  )}
                </div>
              </div>
            )}

            {page?.overlayDataUrl && (
              <Section title={t('tools.data.overlay')}>
                <p className="mb-2 text-[11px] text-muted">
                  {t('tools.data.overlayHint', { value: (page.pixelChangeRatio * 100).toFixed(2) })}
                </p>
                <img
                  src={page.overlayDataUrl}
                  alt={t('tools.data.differencesAlt')}
                  className="mx-auto max-h-[420px] rounded-lg border border-line"
                />
              </Section>
            )}
          </>
        )}
      </div>
    </ToolPanel>
  );
}
