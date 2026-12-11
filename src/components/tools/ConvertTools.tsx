/**
 * Инструменты вкладки «Конвертация» — в PDF и из PDF.
 */

import {
  ArrowDown,
  ArrowUp,
  BookLock,
  Braces,
  FileDown,
  FileSpreadsheet,
  FileText,
  FileType2,
  FolderOpen,
  Image,
  Images,
  Plus,
  Presentation,
  X,
} from 'lucide-react';
import { useState, type ReactNode } from 'react';

import * as api from '../../api/client';
import type {
  OpOutcome,
  PagePreset,
  PdfaReport,
} from '../../api/types';
import { useOpProgress } from '../../app/opprogress';
import { useStore } from '../../app/store';
import type { MessageKey } from '../../lang/areas';
import { useLang } from '../../lang/react';
import {
  Button,
  Callout,
  Checkbox,
  EmptyState,
  Field,
  IconButton,
  NumberInput,
  PageRangeInput,
  Section,
  Segmented,
  Select,
  TextInput,
  formatBytes,
} from '../ui';
import {
  OutcomeSummary,
  RevealButton,
  ToolPanel,
  actionKey,
  baseName,
  sourceOf,
  useJob,
  useOperation,
} from './common';

interface ToolProps {
  onClose: () => void;
}

// ---------------------------------------------------------------------------
// Изображения → PDF
// ---------------------------------------------------------------------------

export function ImagesToPdfTool({ onClose }: ToolProps) {
   const { t } = useLang();
  const { notify, openFiles } = useStore();
  const operation = useOperation<OpOutcome>();
  const [images, setImages] = useState<string[]>([]);
  const [preset, setPreset] = useState<PagePreset>('fit-image');
  const [orientation, setOrientation] = useState<'auto' | 'portrait' | 'landscape'>('auto');
  const [margin, setMargin] = useState(0);
  const [recompress, setRecompress] = useState(false);
  const [quality, setQuality] = useState(85);

  const add = async () => {
    const picked = await api.pickFiles([api.IMAGE_FILTER], true);
    if (picked.length) setImages((current) => [...current, ...picked]);
  };

  const move = (from: number, to: number) => {
    if (to < 0 || to >= images.length) return;
    setImages((current) => {
      const next = [...current];
      const [item] = next.splice(from, 1);
      next.splice(to, 0, item);
      return next;
    });
  };

  const run = async () => {
    if (!images.length) return;
    const output = await api.pickSavePath(await api.suggestOutput(images[0], 'альбом', 'pdf')); // lang-allow: суффикс имени выходного файла
    if (!output) return;

    const outcome = await operation.run(() =>
      api.imagesToPdf(
        images,
        {
          page: preset,
          orientation,
          margin,
          jpegQuality: recompress ? quality : null,
        },
        output,
      ),
    );
    if (outcome) {
      notify({
        kind: 'success',
        title: t('tools.convert.builtTitle'),
        detail: `${formatBytes(outcome.sizeBytes)}`,
        outputs: outcome.outputs,
      });
      await openFiles(outcome.outputs);
      onClose();
    }
  };

  return (
    <ToolPanel
      wide
      title="tools.convert.images.title"
      description="tools.convert.images.description"
      icon={<Image className="h-3.5 w-3.5" />}
      operation={operation}
      onRun={run}
      onClose={onClose}
      runLabel={actionKey('images-to-pdf')}
      disabled={images.length === 0}
    >
      <div className="space-y-4">
        {operation.result && <OutcomeSummary outcome={operation.result} />}

        <div className="flex items-center justify-between gap-2">
          <p className="text-xs text-muted">
            {images.length ? t('tools.convert.images.count', { count: images.length }) : t('tools.common.emptyList')}
          </p>
          <Button icon={<Plus className="h-3.5 w-3.5" />} onClick={add}>
            {t('common.add')}
          </Button>
        </div>

        {images.length > 0 ? (
          <ul className="max-h-56 space-y-1 overflow-y-auto rounded-lg border border-line p-2">
            {images.map((path, index) => (
              <li
                key={`${path}-${index}`}
                className="flex items-center gap-2 rounded px-2 py-1 hover:bg-raised"
              >
                <span className="w-6 shrink-0 text-[11px] tabular-nums text-faint">
                  {index + 1}
                </span>
                <span className="min-w-0 flex-1 truncate text-xs text-secondary" title={path}>
                  {baseName(path)}
                </span>
                <IconButton
                  size="sm"
                  label={t('tools.common.moveUpLong')}
                  icon={<ArrowUp className="h-4 w-4" />}
                  disabled={index === 0}
                  onClick={() => move(index, index - 1)}
                />
                <IconButton
                  size="sm"
                  label={t('tools.common.moveDownLong')}
                  icon={<ArrowDown className="h-4 w-4" />}
                  disabled={index === images.length - 1}
                  onClick={() => move(index, index + 1)}
                />
                <IconButton
                  size="sm"
                  label={t('tools.common.removeFromList')}
                  icon={<X className="h-4 w-4" />}
                  className="hover:text-danger-fg"
                  onClick={() => setImages((c) => c.filter((_, i) => i !== index))}
                />
              </li>
            ))}
          </ul>
        ) : (
          <EmptyState
            icon={<Images className="h-5 w-5" />}
            title={t('tools.common.emptyList')}
            description={t('tools.convert.images.emptyDescription')}
          />
        )}

        <Section title={t('tools.convert.pageSection')}>
          <Segmented
            value={preset}
            onChange={setPreset}
            options={[
              { value: 'fit-image', label: t('tools.convert.pageFitImage') },
              { value: 'a4', label: 'A4' },
              { value: 'a3', label: 'A3' },
              { value: 'letter', label: 'Letter' },
            ]}
          />
        </Section>

        <div className="grid grid-cols-2 gap-3">
          <Field label={t('tools.convert.orientation')}>
            <Select
              value={orientation}
              onChange={setOrientation}
              options={[
                { value: 'auto', label: t('tools.common.automatic') },
                { value: 'portrait', label: t('tools.convert.orientationPortrait') },
                { value: 'landscape', label: t('tools.convert.orientationLandscape') },
              ]}
            />
          </Field>
          <Field label={t('tools.convert.margins')}>
            <NumberInput value={margin} onChange={setMargin} min={0} max={144} suffix={t('tools.edit.unit.pt')} />
          </Field>
        </div>

        <Checkbox
          checked={recompress}
          onChange={setRecompress}
          label={t('tools.convert.recompress')}
          hint={t('tools.convert.recompressHint')}
        />
        {recompress && (
          <Field label={t('tools.convert.quality')}>
            <NumberInput value={quality} onChange={setQuality} min={10} max={100} suffix="%" />
          </Field>
        )}
      </div>
    </ToolPanel>
  );
}

// ---------------------------------------------------------------------------
// Office → PDF
// ---------------------------------------------------------------------------

export function OfficeToPdfTool({ onClose }: ToolProps) {
   const { t } = useLang();
  const { notify, openFiles } = useStore();
  const operation = useOperation<OpOutcome>();
  const [input, setInput] = useState('');

  const pick = async () => {
    const picked = await api.pickFiles(
      [
        {
          nameKey: 'file.office',
          extensions: ['docx', 'doc', 'odt', 'rtf', 'xlsx', 'xls', 'ods', 'csv', 'pptx', 'ppt', 'odp'],
        },
      ],
      false,
    );
    if (picked[0]) setInput(picked[0]);
  };

  const run = async () => {
    if (!input) return;
    const output = await api.pickSavePath(await api.suggestOutput(input, '', 'pdf'));
    if (!output) return;

    const outcome = await operation.run(() => api.officeToPdf(input, output));
    if (outcome) {
      notify({ kind: 'success', title: t('tools.convert.office.doneTitle'), outputs: outcome.outputs });
      await openFiles(outcome.outputs);
      onClose();
    }
  };

  return (
    <ToolPanel
      title="tools.convert.office.title"
      description="tools.convert.office.description"
      icon={<FileType2 className="h-3.5 w-3.5" />}
      operation={operation}
      onRun={run}
      onClose={onClose}
      runLabel={actionKey('office-to-pdf')}
      disabled={!input}
    >
      <div className="space-y-4">
        {operation.result && <OutcomeSummary outcome={operation.result} />}

        <Field label={t('tools.convert.sourceDocument')}>
          <div className="flex gap-2">
            <TextInput value={input} onChange={setInput} placeholder={t('tools.common.pickFile')} />
            <Button icon={<FolderOpen className="h-3.5 w-3.5" />} onClick={pick}>
              {t('tools.common.browse')}
            </Button>
          </div>
        </Field>

        <Callout>
          {t('tools.convert.office.supported')}
        </Callout>
      </div>
    </ToolPanel>
  );
}

// ---------------------------------------------------------------------------
// HTML → PDF
// ---------------------------------------------------------------------------

export function HtmlToPdfTool({ onClose }: ToolProps) {
   const { t } = useLang();
  const { notify, openFiles } = useStore();
  const operation = useOperation<OpOutcome>();
  const [input, setInput] = useState('');
  const [background, setBackground] = useState(true);
  const [headerFooter, setHeaderFooter] = useState(false);
  const [wait, setWait] = useState(600);

  const pick = async () => {
    const picked = await api.pickFiles(
      [{ nameKey: 'file.web', extensions: ['html', 'htm', 'xhtml', 'mhtml'] }],
      false,
    );
    if (picked[0]) setInput(picked[0]);
  };

  const run = async () => {
    if (!input.trim()) return;
    const hint = input.startsWith('http') ? t('ui.page.one') : input;
    const output = await api.pickSavePath(await api.suggestOutput(hint, '', 'pdf'));
    if (!output) return;

    const outcome = await operation.run(() =>
      api.htmlToPdf(
        input.trim(),
        { printBackground: background, headerFooter, waitMs: wait },
        output,
      ),
    );
    if (outcome) {
      notify({ kind: 'success', title: t('tools.convert.html.doneTitle'), outputs: outcome.outputs });
      await openFiles(outcome.outputs);
      onClose();
    }
  };

  return (
    <ToolPanel
      title="tools.convert.html.title"
      description="tools.convert.html.description"
      icon={<Braces className="h-3.5 w-3.5" />}
      operation={operation}
      onRun={run}
      onClose={onClose}
      runLabel={actionKey('html-to-pdf')}
      disabled={!input.trim()}
    >
      <div className="space-y-4">
        {operation.result && <OutcomeSummary outcome={operation.result} />}

        <Field label={t('tools.convert.fileOrUrl')}>
          <div className="flex gap-2">
            <TextInput
              value={input}
              onChange={setInput}
              placeholder={t('tools.convert.urlPlaceholder')}
            />
            <Button icon={<FolderOpen className="h-3.5 w-3.5" />} onClick={pick}>
              {t('tools.common.browse')}
            </Button>
          </div>
        </Field>

        <Checkbox
          checked={background}
          onChange={setBackground}
          label={t('tools.convert.printBackground')}
        />
        <Checkbox
          checked={headerFooter}
          onChange={setHeaderFooter}
          label={t('tools.convert.addHeaders')}
          hint={t('tools.convert.addHeadersHint')}
        />

        <Field
          label={t('tools.convert.waitAfterLoad')}
          hint={t('tools.convert.waitAfterLoadHint')}
        >
          <NumberInput value={wait} onChange={setWait} min={100} max={10000} step={100} suffix={t('ui.unit.ms')} />
        </Field>
      </div>
    </ToolPanel>
  );
}

// ---------------------------------------------------------------------------
// PDF → всё остальное
// ---------------------------------------------------------------------------

// Изображений здесь больше нет: выгрузка страниц в растр переехала в панель
// «Извлечь страницы», где она и была нужна — рядом с выбором диапазона.
// Держать вторую дверь в ту же комнату значило бы поддерживать два набора
// настроек и однажды их разойтись.
type Target = 'docx' | 'xlsx' | 'pptx' | 'text';

const TARGET_META: Record<
  Target,
  { title: MessageKey; description: MessageKey; extension: string; icon: ReactNode }
> = {
  docx: {
    title: 'tools.convert.toDocx.title',
    description:
      'tools.convert.toDocx.description',
    extension: 'docx',
    icon: <FileText className="h-3.5 w-3.5" />,
  },
  xlsx: {
    title: 'tools.convert.toXlsx.title',
    description:
      'tools.convert.toXlsx.description',
    extension: 'xlsx',
    icon: <FileSpreadsheet className="h-3.5 w-3.5" />,
  },
  pptx: {
    title: 'tools.convert.toPptx.title',
    description: 'tools.convert.toPptx.description',
    extension: 'pptx',
    icon: <Presentation className="h-3.5 w-3.5" />,
  },
  text: {
    title: 'tools.convert.toText.title',
    description: 'tools.convert.toText.description',
    extension: 'txt',
    icon: <FileDown className="h-3.5 w-3.5" />,
  },
};

export function FromPdfTool({ onClose, target }: ToolProps & { target: Target }) {
   const { t } = useLang();
  const { active, notify } = useStore();
  const operation = useOperation<OpOutcome>();
  const job = useJob();
  // Текстовая выгрузка короткая и остановки не имеет — номер задания и шкала
  // нужны только офисным форматам: Word, Excel и PowerPoint.
  const office = target !== 'text';
  const progress = useOpProgress(target, operation.running, job.id);
  const [range, setRange] = useState('');
  // Разрешение осталось: по нему растеризуются слайды презентации.
  const [dpi, setDpi] = useState(150);
  const [markdown, setMarkdown] = useState(false);
  const [detectHeadings, setDetectHeadings] = useState(true);
  const [mergeLines, setMergeLines] = useState(true);

  if (!active?.info) return null;
  const meta = TARGET_META[target];
  const source = sourceOf(active, range);

  const run = async () => {
    let outcome: OpOutcome | null;

    if (target === 'text') {
      const extension = markdown ? 'md' : 'txt';
      const output = await api.pickSavePath(
        await api.suggestOutput(active.path, '', extension),
        [{ nameKey: markdown ? 'file.markdown' : 'file.text', extensions: [extension] }],
      );
      if (!output) return;
      outcome = await operation.run(() =>
        markdown
          ? api.pdfToMarkdown(source, range || undefined, output)
          : api.pdfToText(source, { pages: range || null }, output),
      );
    } else {
      const output = await api.pickSavePath(
        await api.suggestOutput(active.path, '', meta.extension),
        [{ nameKey: meta.title, extensions: [meta.extension] }],
      );
      if (!output) return;

      const jobId = job.begin();
      outcome = await operation.run(() => {
        if (target === 'docx') {
          return api.pdfToDocx(
            source,
            { pages: range || null, detectHeadings, mergeLines },
            output,
            jobId,
          );
        }
        if (target === 'xlsx') {
          return api.pdfToXlsx(source, { pages: range || null }, output, jobId);
        }
        return api.pdfToPptx(source, { pages: range || null, dpi }, output, jobId);
      });
      job.end();
    }

    if (outcome) {
      notify({
        kind: 'success',
        title: t('tools.convert.doneTitle', { title: t(meta.title) }),
        detail: t('tools.common.filesCount', { count: outcome.outputs.length }),
        outputs: outcome.outputs,
      });
    }
  };

  return (
    <ToolPanel
      title={t(meta.title)}
      description={t(meta.description)}
      icon={meta.icon}
      operation={operation}
      onRun={run}
      onClose={onClose}
      onStop={office ? job.stop : undefined}
      stopping={job.stopping}
      progress={office ? progress : undefined}
      runLabel={actionKey(`to-${target}`)}
    >
      <div className="space-y-4">
        {operation.result && <OutcomeSummary outcome={operation.result} />}

        <PageRangeInput value={range} onChange={setRange} totalPages={active.info.pageCount} />

        {target === 'text' && (
          <Section title={t('tools.convert.formatSection')}>
            <Segmented
              value={markdown ? 'md' : 'txt'}
              onChange={(value) => setMarkdown(value === 'md')}
              options={[
                { value: 'txt', label: t('tools.convert.plainText') },
                { value: 'md', label: 'Markdown' },
              ]}
            />
            {markdown && (
              <Callout>
                {t('tools.convert.markdownNote')}
              </Callout>
            )}
          </Section>
        )}

        {target === 'docx' && (
          <Section title={t('tools.convert.markupSection')}>
            <Checkbox
              checked={detectHeadings}
              onChange={setDetectHeadings}
              label={t('tools.convert.detectHeadings')}
              hint={t('tools.convert.detectHeadingsHint')}
            />
            <Checkbox
              checked={mergeLines}
              onChange={setMergeLines}
              label={t('tools.convert.mergeLines')}
              hint={t('tools.convert.mergeLinesHint')}
            />
          </Section>
        )}

        {target === 'pptx' && (
          <Field label={t('tools.convert.slideResolution')}>
            <NumberInput value={dpi} onChange={setDpi} min={72} max={300} step={10} suffix="dpi" />
          </Field>
        )}

        {target === 'xlsx' && (
          <Callout>
            {t('tools.convert.xlsxNote')}
          </Callout>
        )}
      </div>
    </ToolPanel>
  );
}

// ---------------------------------------------------------------------------
// PDF/A
// ---------------------------------------------------------------------------

export function PdfaTool({ onClose }: ToolProps) {
   const { t } = useLang();
  const { active, notify } = useStore();
  const operation = useOperation<PdfaReport>();

  if (!active) return null;

  const run = async () => {
    const output = await api.pickSavePath(await api.suggestOutput(active.path, 'pdfa', 'pdf'));
    if (!output) return;

    const report = await operation.run(() => api.pdfToPdfa(sourceOf(active), output));
    if (report) {
      notify({
        kind: report.warnings.length ? 'info' : 'success',
        title: t('tools.convert.pdfa.readyTitle'),
        detail: report.warnings[0],
        outputs: report.outcome.outputs,
      });
    }
  };

  return (
    <ToolPanel
      title="tools.convert.pdfa.title"
      description="tools.convert.pdfa.description"
      icon={<BookLock className="h-3.5 w-3.5" />}
      operation={operation}
      onRun={run}
      onClose={onClose}
      runLabel={actionKey('to-pdfa')}
      footerExtra={
        operation.result?.outcome.outputs[0] ? (
          <RevealButton path={operation.result.outcome.outputs[0]} />
        ) : undefined
      }
    >
      <div className="space-y-4">
        {operation.result && (
          <div className="space-y-3">
            <div className="rounded-xl border border-success-line bg-success-soft p-4">
              <p className="mb-2 text-sm font-semibold text-success-fg">{t('tools.convert.whatDone')}</p>
              <ul className="space-y-1 text-[11px] leading-relaxed text-success-fg">
                {operation.result.applied.map((item, index) => (
                  <li key={index}>• {item}</li>
                ))}
              </ul>
            </div>

            {operation.result.warnings.length > 0 && (
              <Callout kind="warning" title={t('tools.convert.pdfa.warningTitle')}>
                {operation.result.warnings.map((warning, index) => (
                  <p key={index}>{warning}</p>
                ))}
              </Callout>
            )}
          </div>
        )}

        <Callout>
          {t('tools.convert.pdfa.standardNote')}
        </Callout>
      </div>
    </ToolPanel>
  );
}
