/**
 * Инструменты вкладки «Редактирование»: водяной знак, нумерация страниц,
 * нумерация Бейтса и обрезка полей.
 */

import { Crop, FolderOpen, Hash, ListOrdered, Plus, Search, Stamp, X } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';

import * as api from '../../api/client';
import { CoreFailure } from '../../api/client';
import type { Anchor, BatesReport, ContentBox, OpOutcome } from '../../api/types';
import { useOpProgress } from '../../app/opprogress';
import { fontName, useSystemFonts } from '../../app/fonts';
import { useStore } from '../../app/store';
import { useView } from '../../app/view';
import type { MessageKey } from '../../lang/areas';
import { t as translate } from '../../lang/core';
import { useLang } from '../../lang/react';
import {
  AnchorPicker,
  Button,
  Callout,
  Checkbox,
  ColorInput,
  DataRow,
  Field,
  IconButton,
  NumberInput,
  PageRangeInput,
  PageScopePicker,
  Section,
  Segmented,
  Select,
  TextInput,
  pages as pagesLabel,
  scopeToSpec,
  type PageScope,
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

const FONT_OPTIONS: { value: string; label: MessageKey }[] = [
  { value: 'sans', label: 'tools.edit.font.sans' },
  { value: 'sans-bold', label: 'tools.edit.font.sansBold' },
  { value: 'serif', label: 'tools.edit.font.serif' },
  { value: 'serif-bold', label: 'tools.edit.font.serifBold' },
  { value: 'mono', label: 'tools.edit.font.mono' },
];

/**
 * Обобщённые гарнитуры и под ними — установленные в системе.
 *
 * У установленных в списке по две строки, обычная и жирная: водяной знак и
 * номер страницы чаще всего пишут жирным, а отдельного переключателя в этих
 * окнах нет.
 */
function useFontOptions() {
  const installed = useSystemFonts();
  return [
    ...FONT_OPTIONS.map((item) => ({ value: item.value, label: translate(item.label) })),
    ...installed.flatMap((font) => [
      { value: fontName(font.name, false, false), label: font.name },
      ...(font.bold ? [{ value: fontName(font.name, true, false), label: translate('tools.edit.fontBold', { name: font.name }) }] : []),
    ]),
  ];
}

// ---------------------------------------------------------------------------
// Водяной знак
// ---------------------------------------------------------------------------

export function WatermarkTool({ onClose }: ToolProps) {
   const { t } = useLang();
  const { active, notify, reload } = useStore();
  const operation = useOperation<OpOutcome>();
  const job = useJob();
  const progress = useOpProgress('watermark', operation.running, job.id);
  const [kind, setKind] = useState<'text' | 'image'>('text');
  const [text, setText] = useState(t('tools.common.copyStamp'));
  const [imagePath, setImagePath] = useState('');
  const [fontSize, setFontSize] = useState(48);
  const [fontFamily, setFontFamily] = useState('sans-bold');
  const fontOptions = useFontOptions();
  const [color, setColor] = useState('#808080');
  const [opacity, setOpacity] = useState(25);
  const [rotation, setRotation] = useState(45);
  const [anchor, setAnchor] = useState<Anchor>('center');
  const [scale, setScale] = useState(50);
  const [tile, setTile] = useState(false);
  const [behind, setBehind] = useState(false);
  const [range, setRange] = useState('');

  if (!active?.info) return null;

  const run = async () => {
    const output = await api.pickSavePath(await api.suggestOutput(active.path, 'знак', 'pdf')); // lang-allow: суффикс имени выходного файла
    if (!output) return;

    const jobId = job.begin();
    const outcome = await operation.run(() =>
      api.addWatermark(
        sourceOf(active),
        {
          text: kind === 'text' ? text : null,
          imagePath: kind === 'image' ? imagePath : null,
          pages: range || null,
          fontSize,
          fontFamily,
          color,
          opacity: opacity / 100,
          rotation,
          anchor,
          scale: scale / 100,
          tile,
          behind,
        },
        output,
        jobId,
      ),
    );
    job.end();
    if (outcome) {
      notify({ kind: 'success', title: t('tools.edit.watermarkApplied'), outputs: outcome.outputs });
      await reload(active.id);
    }
  };

  const ready = kind === 'text' ? text.trim().length > 0 : imagePath.length > 0;

  return (
    <ToolPanel
      wide
      title="tools.edit.watermark.title"
      description="tools.edit.watermark.description"
      icon={<Stamp className="h-3.5 w-3.5" />}
      operation={operation}
      onRun={run}
      onClose={onClose}
      onStop={job.stop}
      stopping={job.stopping}
      runLabel={actionKey('watermark')}
      progress={progress}
      disabled={!ready}
    >
      <div className="space-y-5">
        {operation.result && <OutcomeSummary outcome={operation.result} />}

        <Segmented
          value={kind}
          onChange={setKind}
          options={[
            { value: 'text', label: t('tools.edit.text') },
            { value: 'image', label: t('tools.edit.image') },
          ]}
        />

        {kind === 'text' ? (
          <>
            <Field label={t('tools.edit.watermarkText')}>
              <TextInput value={text} onChange={setText} placeholder={t('tools.common.copyStamp')} />
            </Field>
            <div className="grid grid-cols-2 gap-3">
              <Field label={t('tools.edit.font')}>
                <Select value={fontFamily} onChange={setFontFamily} options={fontOptions} />
              </Field>
              <Field label={t('tools.edit.fontSize')}>
                <NumberInput value={fontSize} onChange={setFontSize} min={6} max={200} suffix={t('tools.edit.unit.pt')} />
              </Field>
            </div>
            <ColorInput value={color} onChange={setColor} label={t('tools.edit.color')} />
          </>
        ) : (
          <>
            <Field label={t('tools.edit.imageFile')} hint={t('tools.edit.imageFileHint')}>
              <div className="flex gap-2">
                <TextInput value={imagePath} onChange={setImagePath} placeholder={t('tools.common.pickFile')} />
                <Button
                  icon={<FolderOpen className="h-3.5 w-3.5" />}
                  onClick={async () => {
                    const picked = await api.pickFiles([api.IMAGE_FILTER], false);
                    if (picked[0]) setImagePath(picked[0]);
                  }}
                >
                  {t('tools.common.browse')}
                </Button>
              </div>
            </Field>
            <Field label={t('tools.edit.stampWidth')} hint={t('tools.edit.stampWidthHint')}>
              <NumberInput value={scale} onChange={setScale} min={5} max={200} suffix="%" />
            </Field>
          </>
        )}

        <div className="grid grid-cols-2 gap-3">
          <Field label={t('tools.edit.opacity')}>
            <NumberInput value={opacity} onChange={setOpacity} min={1} max={100} suffix="%" />
          </Field>
          <Field label={t('tools.edit.rotation')}>
            <NumberInput value={rotation} onChange={setRotation} min={-180} max={180} suffix="°" />
          </Field>
        </div>

        <Section title={t('tools.edit.position')}>
          <div className="flex items-start gap-4">
            <AnchorPicker value={anchor} onChange={(value) => setAnchor(value as Anchor)} />
            <div className="flex-1 space-y-2">
              <Checkbox
                checked={tile}
                onChange={setTile}
                label={t('tools.edit.tile')}
                hint={t('tools.edit.tileHint')}
              />
              <Checkbox
                checked={behind}
                onChange={setBehind}
                label={t('tools.edit.behind')}
                hint={t('tools.edit.behindHint')}
              />
            </div>
          </div>
        </Section>

        <PageRangeInput value={range} onChange={setRange} totalPages={active.info.pageCount} />
      </div>
    </ToolPanel>
  );
}

// ---------------------------------------------------------------------------
// Нумерация страниц
// ---------------------------------------------------------------------------

export function PageNumbersTool({ onClose }: ToolProps) {
   const { t } = useLang();
  const { active, notify, reload } = useStore();
  const operation = useOperation<OpOutcome>();
  const job = useJob();
  const progress = useOpProgress('page-numbers', operation.running, job.id);
  const [format, setFormat] = useState('{n}');
  const [startAt, setStartAt] = useState(1);
  const [fontSize, setFontSize] = useState(11);
  const [fontFamily, setFontFamily] = useState('sans');
  const fontOptions = useFontOptions();
  const [color, setColor] = useState('#333333');
  const [anchor, setAnchor] = useState<Anchor>('bottom-center');
  const [margin, setMargin] = useState(24);
  const [range, setRange] = useState('');

  if (!active?.info) return null;

  const preview = format
    .replace('{n}', String(startAt))
    .replace('{total}', String(active.info.pageCount))
    .replace('{roman}', 'I');

  const run = async () => {
    const output = await api.pickSavePath(await api.suggestOutput(active.path, 'нумерация', 'pdf')); // lang-allow: суффикс имени выходного файла
    if (!output) return;

    const jobId = job.begin();
    const outcome = await operation.run(() =>
      api.addPageNumbers(
        sourceOf(active),
        { pages: range || null, format, startAt, fontSize, fontFamily, color, anchor, margin },
        output,
        jobId,
      ),
    );
    job.end();
    if (outcome) {
      notify({ kind: 'success', title: t('tools.edit.pagesNumbered'), outputs: outcome.outputs });
      await reload(active.id);
    }
  };

  return (
    <ToolPanel
      wide
      title="tools.edit.pageNumbers.title"
      description="tools.edit.pageNumbers.description"
      icon={<ListOrdered className="h-3.5 w-3.5" />}
      operation={operation}
      onRun={run}
      onClose={onClose}
      onStop={job.stop}
      stopping={job.stopping}
      runLabel={actionKey('page-numbers')}
      progress={progress}
    >
      <div className="space-y-5">
        {operation.result && <OutcomeSummary outcome={operation.result} />}

        <Field
          label={t('tools.edit.template')}
          hint={t('tools.edit.templateHint')}
        >
          <TextInput value={format} onChange={setFormat} monospace />
        </Field>

        <Callout>{t('tools.edit.previewCallout', { preview })}</Callout>

        <div className="grid grid-cols-2 gap-3">
          <Field label={t('tools.edit.startAt')}>
            <NumberInput value={startAt} onChange={setStartAt} min={0} max={99999} />
          </Field>
          <Field label={t('tools.edit.fontSize')}>
            <NumberInput value={fontSize} onChange={setFontSize} min={6} max={48} suffix={t('tools.edit.unit.pt')} />
          </Field>
        </div>

        <div className="grid grid-cols-2 gap-3">
          <Field label={t('tools.edit.font')}>
            <Select value={fontFamily} onChange={setFontFamily} options={fontOptions} />
          </Field>
          <Field label={t('tools.edit.margin')}>
            <NumberInput value={margin} onChange={setMargin} min={0} max={144} suffix={t('tools.edit.unit.pt')} />
          </Field>
        </div>

        <ColorInput value={color} onChange={setColor} label={t('tools.edit.color')} />

        <Section title={t('tools.edit.position')}>
          <AnchorPicker value={anchor} onChange={(value) => setAnchor(value as Anchor)} />
        </Section>

        <PageRangeInput value={range} onChange={setRange} totalPages={active.info.pageCount} />
      </div>
    </ToolPanel>
  );
}

// ---------------------------------------------------------------------------
// Нумерация Бейтса
// ---------------------------------------------------------------------------

export function BatesTool({ onClose }: ToolProps) {
   const { t } = useLang();
  const { documents, notify } = useStore();
  const operation = useOperation<BatesReport>();
  const job = useJob();
  const progress = useOpProgress('bates', operation.running, job.id);
  const [files, setFiles] = useState<string[]>(() => documents.map((doc) => doc.path));
  const [prefix, setPrefix] = useState('');
  const [suffix, setSuffix] = useState('');
  const [start, setStart] = useState(1);
  const [digits, setDigits] = useState(6);
  const [step, setStep] = useState(1);
  const [anchor, setAnchor] = useState<Anchor>('bottom-right');
  const [fontSize, setFontSize] = useState(9);
  const [outputDir, setOutputDir] = useState('');
  const [withBackground, setWithBackground] = useState(false);

  const preview = `${prefix}${String(start).padStart(digits, '0')}${suffix}`;

  const run = async () => {
    if (!files.length) return;
    const jobId = job.begin();
    const report = await operation.run(() =>
      api.applyBates(
        files.map((path) => ({ path, pages: null, password: null })),
        {
          prefix,
          suffix,
          start,
          step,
          digits,
          anchor,
          fontSize,
          outputDir: outputDir || null,
          background: withBackground ? '#FFFFFF' : null,
        },
        jobId,
      ),
    );
    job.end();
    if (report) {
      notify({
        kind: 'success',
        title: t('tools.edit.batesStamped', { count: report.outcome.pageCount }),
        detail: t('tools.edit.batesNextNumber', { number: report.nextNumber }),
        outputs: report.outcome.outputs,
      });
    }
  };

  return (
    <ToolPanel
      wide
      title="tools.edit.bates.title"
      description="tools.edit.bates.description"
      icon={<Hash className="h-3.5 w-3.5" />}
      operation={operation}
      onRun={run}
      onClose={onClose}
      onStop={job.stop}
      stopping={job.stopping}
      runLabel={actionKey('bates')}
      progress={progress}
      disabled={files.length === 0}
    >
      <div className="space-y-5">
        {operation.result && (
          <div className="space-y-3 rounded-xl border border-success-line bg-success-soft p-4">
            <p className="text-sm font-semibold text-success-fg">{t('tools.edit.assignedRanges')}</p>
            <div className="max-h-48 overflow-y-auto">
              {operation.result.assignments.map((assignment) => (
                <DataRow
                  key={assignment.output}
                  label={baseName(assignment.source)}
                  value={`${assignment.firstLabel} — ${assignment.lastLabel} (${pagesLabel(assignment.pagesStamped)})`}
                />
              ))}
            </div>
            <RevealButton path={operation.result.outcome.outputs[0]} />
          </div>
        )}

        <div className="flex items-center justify-between">
          <p className="text-xs text-muted">
            {files.length ? t('tools.edit.documentsCount', { count: files.length }) : t('tools.common.emptyList')}
          </p>
          <Button
            icon={<Plus className="h-3.5 w-3.5" />}
            onClick={async () => {
              const picked = await api.pickFiles([api.PDF_FILTER], true);
              if (picked.length) setFiles((current) => [...current, ...picked]);
            }}
          >
            {t('common.add')}
          </Button>
        </div>

        {files.length > 0 && (
          <ul className="max-h-40 space-y-1 overflow-y-auto rounded-lg border border-line p-2">
            {files.map((path, index) => (
              <li key={`${path}-${index}`} className="flex items-center gap-2 px-2 py-1">
                <span className="w-6 shrink-0 text-[11px] tabular-nums text-faint">
                  {index + 1}
                </span>
                <span className="min-w-0 flex-1 truncate text-xs text-secondary" title={path}>
                  {baseName(path)}
                </span>
                <IconButton
                  icon={<X className="h-4 w-4" />}
                  label={t('tools.common.removeFromList')}
                  onClick={() => setFiles((c) => c.filter((_, i) => i !== index))}
                />
              </li>
            ))}
          </ul>
        )}

        <div className="grid grid-cols-2 gap-3">
          <Field label={t('tools.edit.prefix')} hint={t('tools.edit.prefixHint')}>
            <TextInput value={prefix} onChange={setPrefix} placeholder="ACME-" monospace />
          </Field>
          <Field label={t('tools.edit.suffix')}>
            <TextInput value={suffix} onChange={setSuffix} placeholder="" monospace />
          </Field>
        </div>

        <div className="grid grid-cols-3 gap-3">
          <Field label={t('tools.edit.startAtShort')}>
            <NumberInput value={start} onChange={setStart} min={0} />
          </Field>
          <Field label={t('tools.edit.step')}>
            <NumberInput value={step} onChange={setStep} min={1} />
          </Field>
          <Field label={t('tools.edit.digits')} hint={t('tools.edit.digitsHint')}>
            <NumberInput value={digits} onChange={setDigits} min={1} max={12} />
          </Field>
        </div>

        <Callout>{t('tools.edit.firstSheetNumber', { preview })}</Callout>

        <div className="flex items-start gap-4">
          <Section title={t('tools.edit.position')}>
            <AnchorPicker value={anchor} onChange={(value) => setAnchor(value as Anchor)} />
          </Section>
          <div className="flex-1 space-y-3">
            <Field label={t('tools.edit.fontSize')}>
              <NumberInput value={fontSize} onChange={setFontSize} min={6} max={24} suffix={t('tools.edit.unit.pt')} />
            </Field>
            <Checkbox
              checked={withBackground}
              onChange={setWithBackground}
              label={t('tools.edit.whiteBackground')}
              hint={t('tools.edit.whiteBackgroundHint')}
            />
          </div>
        </div>

        <Field label={t('tools.edit.outputFolder')}>
          <div className="flex gap-2">
            <TextInput value={outputDir} onChange={setOutputDir} placeholder={t('tools.edit.nearSources')} />
            <Button
              icon={<FolderOpen className="h-3.5 w-3.5" />}
              onClick={async () => {
                const dir = await api.pickDirectory(t('tools.edit.pickDir'));
                if (dir) setOutputDir(dir);
              }}
            >
              {t('tools.common.browse')}</Button>
          </div>
        </Field>
      </div>
    </ToolPanel>
  );
}

// ---------------------------------------------------------------------------
// Обрезка
// ---------------------------------------------------------------------------

/** Единицы, в которых человек привык мерить поля. */
type CropUnit = 'pt' | 'mm' | 'cm';

/** Сколько пунктов в одной единице. */
const UNIT_IN_POINTS: Record<CropUnit, number> = {
  pt: 1,
  // Пункт — 1/72 дюйма, дюйм — 25,4 мм.
  mm: 72 / 25.4,
  cm: 720 / 25.4,
};

const UNIT_LABEL: Record<CropUnit, MessageKey> = {
  pt: 'tools.edit.unit.pt',
  mm: 'tools.edit.unit.mm',
  cm: 'tools.edit.unit.cm',
};

/** Сколько знаков после запятой показывать: в пунктах дробь не нужна. */
const UNIT_STEP: Record<CropUnit, number> = { pt: 1, mm: 0.5, cm: 0.1 };

function toUnit(points: number, unit: CropUnit): number {
  const value = points / UNIT_IN_POINTS[unit];
  return unit === 'pt' ? Math.round(value) : Math.round(value * 10) / 10;
}

function fromUnit(value: number, unit: CropUnit): number {
  return value * UNIT_IN_POINTS[unit];
}

/**
 * Обрезка полей: рамка на странице и цифры в панели — одно и то же.
 *
 * Раньше поля набирали вслепую: четыре числа в пунктах, а результат виден
 * только после нажатия. Попасть с первого раза не удавалось никому — люди
 * обрезали, смотрели, отменяли и пробовали снова.
 *
 * Теперь рамку тянут прямо по странице (её рисует просмотрщик), а панель
 * показывает те же величины числами и позволяет их править. Общее состояние —
 * `view.cropDraft`, и это единственный источник правды: панель и рамка не
 * могут разойтись, потому что смотрят в одно поле.
 */
export function CropTool({ onClose }: ToolProps) {
   const { t } = useLang();
  const { active, notify, editInPlace, sourceOf: makeSource } = useStore();
  const view = useView();
  // Обрезка правит открытый документ, а не порождает файл, поэтому сводки
  // «создано файлов» у неё нет. Но панели всё равно нужны ход работы и место
  // для ошибки — берём их у общей обвязки, а сообщение об ошибке поднимаем
  // сами: `editInPlace` ловит ошибку внутри и отдаёт её только всплывашкой.
  const operation = useOperation<boolean>();
  const job = useJob();
  const progress = useOpProgress('crop', operation.running, job.id);
  const [editError, setEditError] = useState<string | null>(null);
  // Отмена — не сбой. `editInPlace` разбирает ошибку сам и наружу отдаёт
  // только «вышло/не вышло», поэтому остановку панель отмечает отдельно:
  // спокойная плашка вместо красного уведомления.
  const [stopped, setStopped] = useState(false);
  const [detecting, setDetecting] = useState(false);
  const [unit, setUnit] = useState<CropUnit>('mm');
  const [applyToMedia, setApplyToMedia] = useState(false);
  // Область применения. Если человек уже отметил страницы в эскизах, начинаем
  // с них: он это сделал не просто так.
  const [scope, setScope] = useState<PageScope>(() =>
    view.selection.length > 0 ? 'selected' : 'all',
  );
  const [custom, setCustom] = useState('');
  const [uniform, setUniform] = useState(true);
  /** Что нашла автоматика. Пока рамку не трогали руками — обрезаем по ней. */
  const [detected, setDetected] = useState<ContentBox[] | null>(null);

  // Страницу берём ту, что сейчас перед глазами: рамку рисуют на ней, а не на
  // той, что была открыта в момент запуска инструмента.
  const page = active?.info?.pages[view.page - 1];
  const draft = view.cropDraft;
  const setDraft = view.setCropDraft;

  const foundRef = useRef<ContentBox[] | null>(null);
  foundRef.current = detected;

  useEffect(() => {
    if (!draft || !page || draft.page !== page.number) return;
    // Рамку подвинули мышью — найденное автоматикой её больше не описывает, и
    // обрезать надо по тому, что человек видит, а не по старым цифрам.
    const found = foundRef.current?.find((box) => box.page === page.number);
    const moved =
      found !== undefined &&
      (Math.abs(found.left - draft.left) > 0.5 ||
        Math.abs(found.top - draft.top) > 0.5 ||
        Math.abs(found.width - draft.width) > 0.5 ||
        Math.abs(found.height - draft.height) > 0.5);
    if (moved) setDetected(null);
  }, [draft, page]);

  // Рамка встаёт **по краю видимой области** — и при открытии инструмента, и
  // при переходе на другую страницу, и после самой обрезки.
  //
  // Прежние поля при этом не переносятся, и это осознанно. После обрезки лист
  // уже стал меньше: рамка, отступающая от его края на прошлые поля, срезала
  // бы второй раз то же самое. По краю области видно, что резать больше
  // нечего, а сузить её заново — одно движение за манипулятор.
  //
  // Размер страницы стоит в зависимостях именно поэтому: обрезка меняет его, и
  // рамка обязана перестроиться следом.
  useEffect(() => {
    if (!page) return;
    const found = foundRef.current?.find((box) => box.page === page.number);
    setDraft({
      page: page.number,
      left: found?.left ?? 0,
      top: found?.top ?? 0,
      width: found?.width ?? page.widthPt,
      height: found?.height ?? page.heightPt,
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [page?.number, page?.widthPt, page?.heightPt, setDraft]);

  // Инструмент закрыли — рамке поверх страницы делать нечего.
  useEffect(() => () => setDraft(null), [setDraft]);

  if (!active?.info || !page || !draft) return null;

  const margins = {
    left: draft.left,
    top: draft.top,
    right: Math.max(0, page.widthPt - draft.left - draft.width),
    bottom: Math.max(0, page.heightPt - draft.top - draft.height),
  };

  /** Правка поля числом: рамка обязана поехать сразу, как при протяжке. */
  const setMargin = (side: keyof typeof margins, valueInUnit: number) => {
    const points = Math.max(0, fromUnit(valueInUnit, unit));
    const next = { ...margins, [side]: points };
    const width = page.widthPt - next.left - next.right;
    const height = page.heightPt - next.top - next.bottom;
    if (width < 12 || height < 12) return;
    // Рамку правили руками — найденное автоматикой больше не описывает её.
    setDetected(null);
    setDraft({ page: page.number, left: next.left, top: next.top, width, height });
  };

  // Одна строка диапазона на весь инструмент: и поиск полей, и обрезка
  // обязаны работать по одному и тому же набору страниц.
  const spec = scopeToSpec(scope, {
    currentPage: page.number,
    selection: view.selection,
    custom,
  });

  /** Поиск содержимого: рамка встаёт по краям текста и картинок. */
  const detect = async () => {
    if (detecting) return;
    setDetecting(true);
    try {
      const boxes = await api.detectContentBox(makeSource(active), spec || null, {
        uniform,
      });
      const mine = boxes.find((box) => box.page === page.number) ?? boxes[0];
      if (!mine || !boxes.some((box) => box.found)) {
        notify({
          kind: 'error',
          title: t('tools.edit.contentNotFoundTitle'),
          detail: t('tools.edit.contentNotFoundDetail'),
        });
        return;
      }
      setDetected(boxes);
      setDraft({
        page: page.number,
        left: mine.left,
        top: mine.top,
        width: mine.width,
        height: mine.height,
      });
      notify({
        kind: 'success',
        title: uniform ? t('tools.edit.marginsFoundAligned') : t('tools.edit.marginsFound'),
        detail: t('tools.edit.marginsFoundDetail', { count: boxes.length }),
      });
    } catch (error) {
      notify({
        kind: 'error',
        title: t('tools.edit.autoCropFailed'),
        detail: error instanceof Error ? error.message : String(error),
      });
    } finally {
      setDetecting(false);
    }
  };

  // Обрезка правит открытый документ, а не порождает файл рядом: человек
  // обрезает поля, чтобы читать **этот** документ.
  const run = async () => {
    if (operation.running) return;
    setEditError(null);
    setStopped(false);
    // Причина сбоя поднимается из-под `editInPlace`: тот ловит ошибку сам и
    // наружу отдаёт только «вышло/не вышло». Панели нужен сам текст ошибки —
    // он остаётся в панели, а не исчезает вместе с уведомлением.
    const failure: { message: string | null } = { message: null };
    const cancelled = { yes: false };
    const jobId = job.begin();
    const done = await operation.run(() =>
      editInPlace(
        active,
        t('tools.edit.cropOp'),
        async (source, output) => {
          try {
            await api.cropDocument(
              source,
              {
                pages: spec || null,
                // Автоматика нашла свою рамку для каждой страницы — их и посылаем.
                // Одна общая рамка резала бы по живому там, где текст стоит иначе.
                pageRects: detected
                  ? detected.map((box) => ({
                      page: box.page,
                      left: box.left,
                      top: box.top,
                      width: box.width,
                      height: box.height,
                    }))
                  : undefined,
                viewRect: detected
                  ? undefined
                  : {
                      left: draft.left,
                      top: draft.top,
                      width: draft.width,
                      height: draft.height,
                    },
                applyToMediaBox: applyToMedia,
              },
              output,
              jobId,
            );
          } catch (error) {
            // Отмена — не сбой: текст ошибки в панели не нужен, её разберёт
            // `handle` ниже.
            if (!(error instanceof CoreFailure && error.cancelled)) {
              failure.message = error instanceof Error ? error.message : String(error);
            }
            throw error;
          }
        },
        {
          // Отмену `editInPlace` не должен показывать красным уведомлением:
          // остановка — обычный исход. Черновик он при этом удаляет сам, а
          // документ остаётся прежним.
          handle: (error) => {
            const stop = error instanceof CoreFailure && error.cancelled;
            if (stop) cancelled.yes = true;
            return stop;
          },
        },
      ),
    );
    job.end();
    if (failure.message) setEditError(failure.message);
    if (cancelled.yes) setStopped(true);
    if (done) {
      setDetected(null);
      notify({
        kind: 'success',
        title: t('tools.edit.croppedTitle'),
        detail: t('tools.edit.croppedDetail'),
      });
    }
  };

  const suffix = t(UNIT_LABEL[unit]);
  const step = UNIT_STEP[unit];

  return (
    <ToolPanel
      wide
      title="tools.edit.crop.title"
      description="tools.edit.crop.description"
      icon={<Crop className="h-3.5 w-3.5" />}
      operation={{
        ...operation,
        error: editError ?? operation.error,
        cancelled: operation.cancelled || stopped,
      }}
      onRun={run}
      onClose={onClose}
      onStop={job.stop}
      stopping={job.stopping}
      progress={progress}
      runLabel={actionKey('crop')}
      // «Выделенные» без выделения молча превратилось бы в «все страницы».
      disabled={scope === 'selected' && view.selection.length === 0}
    >
      <div className="space-y-5">
        <Field label={t('tools.edit.units')}>
          <Segmented
            value={unit}
            onChange={setUnit}
            options={[
              { value: 'mm', label: t('tools.edit.unit.mmLong') },
              { value: 'cm', label: t('tools.edit.unit.cmLong') },
              { value: 'pt', label: t('tools.edit.unit.ptLong'), hint: t('tools.edit.unit.ptHint') },
            ]}
          />
        </Field>

        <Callout>
          {t('tools.edit.cropSummary', {
            page: page.number,
            width: toUnit(page.widthPt, unit),
            height: toUnit(page.heightPt, unit),
            unit: suffix,
            width2: toUnit(draft.width, unit),
            height2: toUnit(draft.height, unit),
          })}
        </Callout>

        <div className="grid grid-cols-2 gap-3">
          <Field label={t('tools.edit.side.left')}>
            <NumberInput
              value={toUnit(margins.left, unit)}
              onChange={(value) => setMargin('left', value)}
              min={0}
              step={step}
              suffix={suffix}
            />
          </Field>
          <Field label={t('tools.edit.side.right')}>
            <NumberInput
              value={toUnit(margins.right, unit)}
              onChange={(value) => setMargin('right', value)}
              min={0}
              step={step}
              suffix={suffix}
            />
          </Field>
          <Field label={t('tools.edit.side.top')}>
            <NumberInput
              value={toUnit(margins.top, unit)}
              onChange={(value) => setMargin('top', value)}
              min={0}
              step={step}
              suffix={suffix}
            />
          </Field>
          <Field label={t('tools.edit.side.bottom')}>
            <NumberInput
              value={toUnit(margins.bottom, unit)}
              onChange={(value) => setMargin('bottom', value)}
              min={0}
              step={step}
              suffix={suffix}
            />
          </Field>
        </div>

        <Section title={t('tools.edit.autoSection')}>
          <div className="space-y-3">
            <Button
              icon={<Search className="h-3.5 w-3.5" />}
              onClick={() => void detect()}
              disabled={detecting}
            >
              {detecting ? t('tools.edit.searchingContent') : t('tools.edit.findAndAlign')}
            </Button>
            <Checkbox
              checked={uniform}
              onChange={setUniform}
              label={t('tools.edit.uniformMargins')}
              hint={t('tools.edit.uniformMarginsHint')}
            />
            {detected && (
              <p className="text-[11px] text-success-fg">
                {t('tools.edit.framesFound', { count: detected.length })}
              </p>
            )}
          </div>
        </Section>

        <Checkbox
          checked={applyToMedia}
          onChange={setApplyToMedia}
          label={t('tools.edit.mediaBox')}
          hint={t('tools.edit.mediaBoxHint')}
        />

        <PageScopePicker
          scope={scope}
          onScopeChange={setScope}
          custom={custom}
          onCustomChange={setCustom}
          currentPage={page.number}
          selection={view.selection}
          totalPages={active.info.pageCount}
        />
      </div>
    </ToolPanel>
  );
}
