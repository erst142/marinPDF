/**
 * Инструменты вкладки «Оптимизация»: сжатие, восстановление, распознавание.
 */

import { useEffect, useRef, useState } from 'react';
import { Minimize2, ScanText, Square, Wrench } from 'lucide-react';

import * as api from '../../api/client';
import type {
  CompressLevel,
  CompressReport,
  OcrEngineId,
  OcrEngineInfo,
  OcrJobProgress,
  OcrReport,
  RepairReport,
  SizeForecast,
  TargetCompressReport,
} from '../../api/types';
import { useOpProgress } from '../../app/opprogress';
import { expandRange } from '../../app/pagerange';
import { useStore } from '../../app/store';
import type { MessageKey } from '../../lang/areas';
import { useLang } from '../../lang/react';
import {
  Button,
  Callout,
  Checkbox,
  DataRow,
  Field,
  NumberInput,
  PageRangeInput,
  ProgressBar,
  Section,
  Segmented,
  Slider,
  Select,
  formatBytes,
  formatDuration,
  pages as pagesLabel,
} from '../ui';
import {
  RevealButton,
  ToolPanel,
  actionKey,
  sourceOf,
  useJob,
  useOperation,
} from './common';

interface ToolProps {
  onClose: () => void;
}

// ---------------------------------------------------------------------------
// Сжатие
// ---------------------------------------------------------------------------

const LEVEL_HINTS: Record<CompressLevel, MessageKey> = {
  lossless: 'tools.optimize.hint.lossless',
  balanced: 'tools.optimize.hint.balanced',
  strong: 'tools.optimize.hint.strong',
  extreme: 'tools.optimize.hint.extreme',
};

/** Границы целевого размера: от 50 КБ до 4 ГБ. */
const TARGET_MIN = 50 * 1024;
const TARGET_MAX = 4096 * 1024 * 1024;
/**
 * Делений ползунка: на логарифмической шкале их тысяча — шаг меньше
 * процента, а на линейной половина шкалы пришлась бы на мегабайты.
 */
const TARGET_STEPS = 1000;

/** Положение ползунка для размера в байтах. */
function targetPosition(bytes: number): number {
  const clamped = Math.min(TARGET_MAX, Math.max(TARGET_MIN, bytes));
  const ratio = Math.log(clamped / TARGET_MIN) / Math.log(TARGET_MAX / TARGET_MIN);
  return Math.round(ratio * TARGET_STEPS);
}

/** Размер в байтах для положения ползунка. */
function targetBytesAt(position: number): number {
  return Math.round(TARGET_MIN * Math.pow(TARGET_MAX / TARGET_MIN, position / TARGET_STEPS));
}

export function CompressTool({ onClose }: ToolProps) {
   const { t } = useLang();
  const { active, notify } = useStore();
  const operation = useOperation<CompressReport>();
  const job = useJob();
  // Ход работы: сжатие сотни сканов идёт минутами, и без шкалы окно
  // выглядит зависшим. Берём только ход своего задания: то же сжатие могло
  // пойти из пакетной обработки.
  const progress = useOpProgress('compress', operation.running, job.id);
  const [level, setLevel] = useState<CompressLevel>('balanced');
  const [grayscale, setGrayscale] = useState(false);
  const [jbig2, setJbig2] = useState(false);
  const [stripMetadata, setStripMetadata] = useState(true);
  const [normalizeBackground, setNormalizeBackground] = useState(false);
  const [deskew, setDeskew] = useState(false);
  const [custom, setCustom] = useState(false);
  const [dpi, setDpi] = useState(200);
  const [quality, setQuality] = useState(82);
  // Сжатие до целевого размера — отдельная операция: ступень подбирает
  // ядро, и человек задаёт только верхнюю границу («влезть в 2 МБ»).
  const target = useOperation<TargetCompressReport>();
  const targetJob = useJob();
  const targetProgress = useOpProgress('compress', target.running, targetJob.id);
  const [targetBytes, setTargetBytes] = useState(2 * 1024 * 1024);
  // Прогноз размера считает ядро: клиент не знает ни числа пикселей
  // картинок, ни их разрешения на странице, а без этого прогноз был бы
  // догадкой.
  //
  // Запрос отложен: переключатели меняют значение десятками раз в
  // секунду, а каждый прогноз — это чтение документа с диска.
  const [forecast, setForecast] = useState<SizeForecast | null>(null);
  const [forecastBusy, setForecastBusy] = useState(false);
  useEffect(() => {
    if (!active?.info) return;
    let alive = true;
    setForecastBusy(true);
    const timer = window.setTimeout(() => {
      void api
        .estimateCompressedSize(sourceOf(active), {
          level,
          grayscale,
          jbig2,
          stripMetadata,
          normalizeBackground,
          deskew,
          targetDpi: custom ? dpi : null,
          jpegQuality: custom ? quality : null,
        })
        .then((result) => {
          if (!alive) return;
          setForecast(result);
          setForecastBusy(false);
        })
        .catch(() => {
          if (!alive) return;
          setForecast(null);
          setForecastBusy(false);
        });
    }, 350);
    return () => {
      alive = false;
      window.clearTimeout(timer);
    };
  }, [
    active,
    level,
    grayscale,
    jbig2,
    stripMetadata,
    normalizeBackground,
    deskew,
    custom,
    dpi,
    quality,
  ]);

  if (!active?.info) return null;

  // На сколько процентов файл поменьше по прогнозу.
  const forecastSaving =
    forecast && forecast.originalSize > 0
      ? Math.max(0, Math.round((1 - forecast.estimatedSize / forecast.originalSize) * 100))
      : 0;

  const runTarget = async () => {
    const output = await api.pickSavePath(
      await api.suggestOutput(active.path, 'сжато', 'pdf'), // lang-allow: суффикс имени выходного файла
    );
    if (!output) return;
    const jobId = targetJob.begin();
    const report = await target.run(() =>
      api.compressToTargetSize(sourceOf(active), { targetBytes }, output, jobId),
    );
    targetJob.end();
    if (report) {
      notify({
        kind: report.targetReached ? 'success' : 'info',
        title: report.targetReached
          ? t('tools.optimize.fileSize', { size: formatBytes(report.compressedSize) })
          : t('tools.optimize.targetUnreachable'),
        detail: report.targetReached
          ? undefined
          : t('tools.optimize.targetUnreachableDetail'),
        outputs: report.outcome.outputs,
      });
    }
  };

  const run = async () => {
    const output = await api.pickSavePath(await api.suggestOutput(active.path, 'сжато', 'pdf')); // lang-allow: суффикс имени выходного файла
    if (!output) return;

    const jobId = job.begin();
    const report = await operation.run(() =>
      api.compressDocument(
        sourceOf(active),
        {
          level,
          grayscale,
          jbig2,
          stripMetadata,
          normalizeBackground,
          deskew,
          targetDpi: custom ? dpi : null,
          jpegQuality: custom ? quality : null,
        },
        output,
        jobId,
      ),
    );
    job.end();
    if (report) {
      const saved = report.originalSize - report.compressedSize;
      notify({
        kind: 'success',
        title:
          saved > 0
            ? t('tools.optimize.savedBy', { size: formatBytes(saved), ratio: report.ratio.toFixed(1) })
            : t('tools.optimize.alreadyOptimal'),
        outputs: report.outcome.outputs,
      });
    }
  };

  return (
    <ToolPanel
      title="tools.optimize.compress.title"
      descriptionText={t('tools.optimize.compress.description', { size: formatBytes(active.info.sizeBytes) })}
      icon={<Minimize2 className="h-3.5 w-3.5" />}
      operation={operation}
      onRun={run}
      onClose={onClose}
      onStop={job.stop}
      stopping={job.stopping}
      runLabel={actionKey('compress')}
      progress={progress}
      // И наоборот: пока подбирается размер, обычное сжатие не запускаем.
      disabled={target.running}
    >
      <div className="space-y-5">
        {operation.result && (
          <div className="space-y-2 rounded-xl border border-success-line bg-success-soft p-4">
            <p className="text-sm font-semibold text-success-fg">
              {formatBytes(operation.result.originalSize)} →{' '}
              {formatBytes(operation.result.compressedSize)}
            </p>
            <div>
              <DataRow label={t('tools.optimize.ratio')} value={`${operation.result.ratio.toFixed(2)}×`} />
              <DataRow
                label={t('tools.optimize.imagesProcessed')}
                value={operation.result.imagesProcessed}
              />
              {operation.result.imagesBilevel > 0 && (
                <DataRow
                  label={t('tools.optimize.toJbig2')}
                  value={operation.result.imagesBilevel}
                />
              )}
              <DataRow
                label={t('tools.optimize.skipped')}
                value={`${operation.result.imagesSkipped} (${t('tools.optimize.skippedReason')})`}
              />
              <DataRow
                label={t('common.time')}
                value={formatDuration(operation.result.outcome.elapsedMs)}
              />
            </div>
            <RevealButton path={operation.result.outcome.outputs[0]} />
          </div>
        )}

        <Section title={t('tools.optimize.forecastSection')}>
          {forecast ? (
            <div className="space-y-2" aria-busy={forecastBusy}>
              <div className="flex items-baseline gap-2">
                <span className="text-sm tabular-nums text-muted">
                  {formatBytes(forecast.originalSize)}
                </span>
                <span className="text-sm text-muted">→</span>
                <span className="text-2xl font-semibold tabular-nums text-primary">
                  ≈ {formatBytes(forecast.estimatedSize)}
                </span>
              </div>
              <DataRow
                label={t('tools.optimize.forecastSaving')}
                value={`${forecastSaving} %`}
              />
              <DataRow
                label={t('tools.optimize.forecastImages')}
                value={t('tools.optimize.forecastImagesValue', {
                  reshaped: forecast.imagesReshaped,
                  total: forecast.imagesReshaped + forecast.imagesKept,
                })}
              />
              <p className="text-[11px] leading-relaxed text-faint">
                {forecast.approximate
                  ? t('tools.optimize.forecastNoImages')
                  : t('tools.optimize.forecastNote')}
              </p>
              {jbig2 && (
                <p className="text-[11px] leading-relaxed text-faint">
                  {t('tools.optimize.forecastJbig2')}
                </p>
              )}
            </div>
          ) : (
            <p className="text-[11px] leading-relaxed text-faint">
              {t('tools.optimize.forecastPending')}
            </p>
          )}
        </Section>

        <Section title={t('tools.optimize.levelSection')}>
          <Segmented
            value={level}
            onChange={setLevel}
            options={[
              { value: 'lossless', label: t('tools.optimize.level.lossless') },
              { value: 'balanced', label: t('tools.optimize.level.balanced') },
              { value: 'strong', label: t('tools.optimize.level.strong') },
              { value: 'extreme', label: t('tools.optimize.level.extreme') },
            ]}
          />
          <p className="text-[11px] leading-relaxed text-muted">{t(LEVEL_HINTS[level])}</p>
        </Section>

        <Callout>
          {t('tools.optimize.dpiNote')}
        </Callout>

        <Section title={t('tools.optimize.extraSection')}>
          <Checkbox
            checked={stripMetadata}
            onChange={setStripMetadata}
            label={t('tools.optimize.stripMetadata')}
          />
          <Checkbox
            checked={grayscale}
            onChange={setGrayscale}
            label={t('tools.optimize.grayscale')}
            hint={t('tools.optimize.grayscaleHint')}
          />
          <Checkbox
            checked={jbig2}
            onChange={setJbig2}
            label={t('tools.optimize.jbig2')}
            hint={t('tools.optimize.jbig2Hint')}
          />
          <Checkbox
            checked={custom}
            onChange={setCustom}
            label={t('tools.optimize.custom')}
            disabled={level === 'lossless'}
          />
          <Checkbox
            checked={normalizeBackground}
            onChange={setNormalizeBackground}
            label={t('tools.optimize.normalizeBackground')}
            hint={t('tools.optimize.normalizeBackgroundHint')}
            disabled={level === 'lossless'}
          />
          <Checkbox
            checked={deskew}
            onChange={setDeskew}
            label={t('tools.optimize.deskew')}
            hint={t('tools.optimize.deskewHint')}
            disabled={level === 'lossless'}
          />
        </Section>

        {custom && level !== 'lossless' && (
          <div className="grid grid-cols-2 gap-3">
            <Field label={t('tools.optimize.targetDpi')}>
              <NumberInput value={dpi} onChange={setDpi} min={36} max={600} suffix="dpi" />
            </Field>
            <Field label={t('tools.optimize.jpegQuality')}>
              <NumberInput value={quality} onChange={setQuality} min={10} max={100} suffix="%" />
            </Field>
          </div>
        )}

        <Section title={t('tools.optimize.targetSection')}>
          <p className="mb-2 text-[11px] leading-relaxed text-muted">
            {t('tools.optimize.targetHint')}
          </p>
          <div className="flex items-center gap-3">
            <Slider
              className="min-w-0 flex-1"
              label={t('tools.optimize.targetSection')}
              value={targetPosition(targetBytes)}
              onChange={(position) => setTargetBytes(targetBytesAt(position))}
              min={0}
              max={TARGET_STEPS}
              valueText={formatBytes(targetBytes)}
            />
            <span className="w-20 shrink-0 text-right text-xs tabular-nums text-primary">
              {formatBytes(targetBytes)}
            </span>
          </div>
          <div className="mt-3 flex items-center gap-2">
            <Button
              variant="secondary"
              loading={target.running}
              // Пока идёт обычное сжатие, вторую операцию не запускаем.
              disabled={operation.running}
              onClick={() => void runTarget()}
            >
              {t('tools.optimize.compressToSize')}
            </Button>
            {target.running && (
              <Button
                variant="ghost"
                icon={<Square className="h-3.5 w-3.5" />}
                disabled={targetJob.stopping}
                onClick={targetJob.stop}
              >
                {targetJob.stopping ? t('tools.common.stopping') : t('tools.common.stop')}
              </Button>
            )}
          </div>
          {target.running && (
            <div className="mt-2">
              <ProgressBar value={targetProgress?.value ?? 0} label={targetProgress?.label} />
            </div>
          )}
          {target.cancelled && !target.running && (
            <div className="mt-2">
              <Callout kind="info" title={t('tools.common.operationStopped')}>
                <p>{t('tools.common.cancelledBody')}</p>
              </Callout>
            </div>
          )}
          <div className="mt-2 flex flex-wrap gap-1">
            {[1, 2, 5, 10].map((size) => (
              <button
                key={size}
                type="button"
                onClick={() => setTargetBytes(size * 1024 * 1024)}
                className="rounded-lg border border-line px-2 py-1 text-[11px] text-muted transition-colors hover:bg-raised hover:text-primary"
              >
                {size} {t('tools.optimize.unit.mb')}
              </button>
            ))}
          </div>

          {target.result && (
            <div className="mt-3 space-y-2 rounded-xl border border-success-line bg-success-soft p-4">
              <p className="text-sm font-semibold text-success-fg">
                {formatBytes(target.result.originalSize)} →{' '}
                {formatBytes(target.result.compressedSize)}
              </p>
              <DataRow
                label={t('tools.optimize.targetReached')}
                value={target.result.targetReached ? t('tools.optimize.yes') : t('tools.optimize.targetReachedNo')}
              />
              <DataRow label={t('tools.optimize.stepsTried')} value={target.result.stepsTried} />
              <DataRow
                label={t('tools.optimize.imageDpi')}
                value={target.result.dpi === null ? t('tools.optimize.lossless') : `${target.result.dpi} dpi`}
              />
              <DataRow
                label={t('tools.optimize.jpegQuality')}
                value={target.result.jpegQuality === null ? '—' : `${target.result.jpegQuality}%`}
              />
              <DataRow label={t('common.time')} value={formatDuration(target.result.outcome.elapsedMs)} />
              {target.result.outcome.notes.length > 0 && (
                <ul className="space-y-1 text-[11px] leading-relaxed text-success-fg">
                  {target.result.outcome.notes.map((note, index) => (
                    <li key={index}>• {note}</li>
                  ))}
                </ul>
              )}
              <RevealButton path={target.result.outcome.outputs[0]} />
            </div>
          )}
        </Section>
      </div>
    </ToolPanel>
  );
}

// ---------------------------------------------------------------------------
// Восстановление
// ---------------------------------------------------------------------------

export function RepairTool({ onClose }: ToolProps) {
   const { t } = useLang();
  const { active, notify } = useStore();
  const operation = useOperation<RepairReport>();

  if (!active) return null;

  const run = async () => {
    const output = await api.pickSavePath(
      await api.suggestOutput(active.path, 'восстановлено', 'pdf'), // lang-allow: суффикс имени выходного файла
    );
    if (!output) return;

    const report = await operation.run(() => api.repairDocument(sourceOf(active), output));
    if (report) {
      notify({
        kind: 'success',
        title: t('tools.optimize.repair.doneTitle', { pages: pagesLabel(report.recoveredPages) }),
        detail: report.strategy,
        outputs: report.outcome.outputs,
      });
    }
  };

  return (
    <ToolPanel
      title="tools.optimize.repair.title"
      description="tools.optimize.repair.description"
      icon={<Wrench className="h-3.5 w-3.5" />}
      operation={operation}
      onRun={run}
      onClose={onClose}
      runLabel={actionKey('repair')}
    >
      <div className="space-y-4">
        {operation.result && (
          <div className="space-y-2 rounded-xl border border-success-line bg-success-soft p-4">
            <p className="text-sm font-semibold text-success-fg">{t('tools.optimize.repair.restoredTitle')}</p>
            <DataRow label={t('tools.optimize.repair.strategy')} value={operation.result.strategy} />
            <DataRow label={t('tools.optimize.repair.recoveredPages')} value={operation.result.recoveredPages} />
            <RevealButton path={operation.result.outcome.outputs[0]} />
          </div>
        )}

        <Callout>
          {t('tools.optimize.repair.note')}
        </Callout>
      </div>
    </ToolPanel>
  );
}

// ---------------------------------------------------------------------------
// Распознавание текста
// ---------------------------------------------------------------------------

/** Названия языков PP-OCR: движок знает коды, а человеку нужны слова. */
const OCR_LANGUAGE_NAMES: Record<string, MessageKey> = {
  ru: 'lang.ru',
  uk: 'lang.uk',
  be: 'lang.be',
  bg: 'lang.bg',
  en: 'lang.en',
  af: 'lang.af',
  bs: 'lang.bs',
  cs: 'lang.cs',
  cy: 'lang.cy',
  da: 'lang.da',
  de: 'lang.de',
  el: 'lang.el',
  es: 'lang.es',
  et: 'lang.et',
  fa: 'lang.fa',
  fr: 'lang.fr',
  ga: 'lang.ga',
  hi: 'lang.hi',
  hr: 'lang.hr',
  hu: 'lang.hu',
  id: 'lang.id',
  is: 'lang.is',
  it: 'lang.it',
  la: 'lang.la',
  lt: 'lang.lt',
  lv: 'lang.lv',
  mr: 'lang.mr',
  ms: 'lang.ms',
  ne: 'lang.ne',
  nl: 'lang.nl',
  pl: 'lang.pl',
  pt: 'lang.pt',
  sa: 'lang.sa',
  sk: 'lang.sk',
  sl: 'lang.sl',
  sq: 'lang.sq',
  sr: 'lang.sr',
  sv: 'lang.sv',
  sw: 'lang.sw',
  ta: 'lang.ta',
  te: 'lang.te',
  th: 'lang.th',
  tl: 'lang.tl',
  tr: 'lang.tr',
  ur: 'lang.ur',
  uz: 'lang.uz',
  no: 'lang.no',
  ar: 'lang.ar',
  ja: 'lang.ja',
  ko: 'lang.ko',
  zh: 'lang.zh',
};

/**
 * Сколько ещё ждать: по средней странице из уже распознанных.
 *
 * Первые страницы оценку не дают — до первой готовой страницы средней нет,
 * и честнее промолчать, чем показать «осталось 0 с».
 */
function remaining(progress: TimedProgress, startedAt: number, now: number): number | null {
  if (progress.done === 0 || progress.page === null) return null;
  // Средняя страница — по моменту последнего события, а не по тикающим
  // часам: иначе, пока идёт текущая страница, оценка росла бы, а не таяла.
  const perPage = (progress.at - startedAt) / progress.done;
  return Math.max(0, perPage * (progress.total - progress.done) - (now - progress.at));
}

/** Ход работы и момент, когда он пришёл. */
type TimedProgress = OcrJobProgress & { at: number };

/** Время словами для шкалы: «1:05», «12:30», «1:02:03». */
function clock(ms: number): string {
  const total = Math.max(0, Math.round(ms / 1000));
  const hours = Math.floor(total / 3600);
  const minutes = Math.floor((total % 3600) / 60);
  const seconds = total % 60;
  const two = (value: number) => String(value).padStart(2, '0');
  return hours > 0 ? `${hours}:${two(minutes)}:${two(seconds)}` : `${minutes}:${two(seconds)}`;
}

/**
 * Ход распознавания: шкала, страница, прошло и осталось.
 *
 * Страница скана идёт секунды, а документ бывает в сотни листов: без шкалы
 * человек видел крутящийся значок и не знал, ждать ему минуту или час.
 * Ядро сообщает о каждой странице событием `ocr://progress`, а «осталось»
 * считается здесь — по средней странице из уже готовых.
 */
function OcrProgressCard({
  progress,
  startedAt,
  stopping,
}: {
  progress: TimedProgress | null;
  startedAt: number;
  stopping: boolean;
}) {
   const { t } = useLang();
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, []);
  const share = progress && progress.total > 0 ? progress.done / progress.total : 0;
  const left = progress ? remaining(progress, startedAt, now) : null;
  return (
    <div className="space-y-2 rounded-xl border border-accent-line bg-accent-soft p-4">
      <div className="flex items-baseline justify-between gap-2">
        <p className="text-sm font-semibold text-accent-soft-fg">
          {progress === null
            ? t('tools.ocr.preparing')
            : progress.page === null
              ? t('tools.ocr.writing')
              : t('tools.ocr.pageProgress', { page: progress.page, done: progress.done + 1, total: progress.total })}
        </p>
        <span className="text-xs tabular-nums text-accent-soft-fg">{Math.round(share * 100)} %</span>
      </div>
      <ProgressBar value={share} />
      <div className="flex items-center justify-between gap-2 text-[11px] tabular-nums text-secondary">
        <span>
          {t('tools.ocr.elapsed', { time: clock(now - startedAt) })}
          {left !== null && ` · ${t('tools.ocr.left', { time: clock(left) })}`}
        </span>
      </div>
      {stopping && (
        <p className="text-[11px] text-muted">
          {t('tools.ocr.pageFinishing')}
        </p>
      )}
    </div>
  );
}

export function OcrTool({ onClose }: ToolProps) {
   const { t } = useLang();
  const { active, notify, reload } = useStore();
  const operation = useOperation<OcrReport>();
  const [progress, setProgress] = useState<TimedProgress | null>(null);
  const [startedAt, setStartedAt] = useState(0);
  const [stopping, setStopping] = useState(false);
  const job = useRef<string | null>(null);

  // События хода работы — только своего задания: распознавание могло идти и
  // из пакетной обработки.
  useEffect(() => {
    let stop: (() => void) | undefined;
    let alive = true;
    void api
      .onOcrProgress((update) => {
        if (update.jobId === job.current) setProgress({ ...update, at: Date.now() });
      })
      .then((unsubscribe) => {
        if (alive) stop = unsubscribe;
        else unsubscribe();
      });
    return () => {
      alive = false;
      stop?.();
    };
  }, []);
  const [engine, setEngine] = useState<OcrEngineInfo | null>(null);
  const [engineChoice, setEngineChoice] = useState<'auto' | OcrEngineId>('auto');
  const [mode, setMode] = useState<'searchable' | 'text'>('searchable');
  const [language, setLanguage] = useState('auto');
  const [dpi, setDpi] = useState(300);
  const [range, setRange] = useState('');
  const [skipWithText, setSkipWithText] = useState(true);
  const [preprocess, setPreprocess] = useState(true);
  const [deskew, setDeskew] = useState(true);
  const [dropColor, setDropColor] = useState(false);

  useEffect(() => {
    api.ocrEngineInfo().then(setEngine).catch(() => setEngine(null));
  }, []);

  if (!active?.info) return null;

  // `null` — обход страниц был неполным: процент «скана» тогда неправдив.
  const scanned =
    active.info.scannedRatio === null ? null : Math.round(active.info.scannedRatio * 100);

  // Сколько выбранных страниц ядро пропустит как «уже с текстом». Признак
  // приходит ленивым запросом, поэтому `null` — «не удалось определить» —
  // в подсчёт не входит: врать про такие страницы нельзя.
  const pageCount = active.info.pageCount;
  const pageFlags = active.info.pages;
  const targets = expandRange(range, pageCount);
  const known = targets
    .map((page) => pageFlags[page - 1]?.hasText)
    .filter((flag): flag is boolean => flag !== null && flag !== undefined);
  const withText = known.filter(Boolean).length;
  // Все выбранные страницы с текстом: ядро пропустит их и вернёт отказ, а файл
  // так и не создастся. Сказать об этом заранее — честнее, чем увидеть ошибку
  // после выбора имени файла.
  const everythingSkipped =
    mode === 'searchable' &&
    skipWithText &&
    targets.length > 0 &&
    known.length === targets.length &&
    withText === targets.length;
  const engines = engine?.engines ?? [];
  const ppocr = engines.find((item) => item.id === 'ppocr');
  const anyAvailable = engines.some((item) => item.available);
  const chosen = engines.find((item) => item.id === engineChoice);
  const ready = engineChoice === 'auto' ? anyAvailable : Boolean(chosen?.available);

  // Языки — того движка, который будет работать. У PP-OCR они свои: кириллица
  // из скачанного распознавателя может быть и там, где у Windows её нет.
  const languageOptions =
    engineChoice === 'ppocr'
      ? (ppocr?.languages ?? []).map((code) => ({
          value: code,
          label: OCR_LANGUAGE_NAMES[code] ? t(OCR_LANGUAGE_NAMES[code]) : code,
        }))
      : (engine?.languages ?? []).map((item) => ({ value: item.tag, label: item.name }));

  const confidences = (operation.result?.pages ?? [])
    .map((page) => page.confidence)
    .filter((value): value is number => value !== null);
  const meanConfidence = confidences.length
    ? confidences.reduce((sum, value) => sum + value, 0) / confidences.length
    : null;

  const run = async () => {
    const jobId = `ocr-${Date.now()}`;
    job.current = jobId;
    setProgress(null);
    setStopping(false);
    setStartedAt(Date.now());
    const options = {
      pages: range.trim() || null,
      language,
      dpi,
      skipPagesWithText: skipWithText,
      preprocess,
      deskew,
      dropColor,
      engine: engineChoice,
    };

    if (mode === 'text') {
      const report = await operation.run(() => api.ocrExtractText(sourceOf(active), options, jobId));
      if (report) {
        const words = report.pages.reduce((sum, page) => sum + page.words, 0);
        notify({
          kind: 'success',
          title: t('tools.ocr.textRecognized'),
          detail: t('tools.ocr.wordsFoundCount', { count: words }),
        });
      }
      return;
    }

    const output = await api.pickSavePath(
      await api.suggestOutput(active.path, 'распознано', 'pdf'), // lang-allow: суффикс имени выходного файла
    );
    if (!output) return;

    // Время — с момента, когда файл выбран: диалог сохранения не работа.
    setStartedAt(Date.now());
    const report = await operation.run(() =>
      api.ocrMakeSearchable(sourceOf(active), options, output, jobId),
    );
    if (report?.outcome) {
      notify({
        kind: 'success',
        title: t('tools.ocr.layerAdded'),
        detail: t('tools.ocr.layerAddedDetail'),
        outputs: report.outcome.outputs,
      });
      await reload(active.id);
    }
  };

  return (
    <ToolPanel
      wide
      title="tools.ocr.title"
      description="tools.ocr.description"
      icon={<ScanText className="h-3.5 w-3.5" />}
      operation={operation}
      onRun={run}
      onClose={onClose}
      onStop={() => {
        if (!job.current) return;
        setStopping(true);
        void api.cancelOcr(job.current).catch(() => undefined);
      }}
      runLabel={mode === 'text' ? actionKey('ocr') : t('tools.ocr.createSearchable')}
      disabled={!ready}
    >
      <div className="space-y-5">
        {engine && !anyAvailable && (
          <Callout kind="danger" title={t('tools.ocr.engineMissingTitle')}>
            {engine.hint} {t('tools.ocr.engineMissingBody')}
          </Callout>
        )}

        {engine && chosen && !chosen.available && chosen.hint && (
          <Callout kind="warning" title={t('tools.ocr.engineNotReadyTitle', { name: chosen.name })}>
            {chosen.hint}
          </Callout>
        )}

        {engine?.available && !engine.hasRussian && engineChoice !== 'ppocr' && (
          <Callout kind="warning" title={t('tools.ocr.russianMissingTitle')}>
            {t('tools.ocr.russianMissingBody', { list: engine.languages.map((item) => item.name).join(', '), hint: engine.hint })}
          </Callout>
        )}

        {operation.running && (
          <OcrProgressCard progress={progress} startedAt={startedAt} stopping={stopping} />
        )}

        {scanned !== null && scanned > 0 && (
          <Callout>
            {t('tools.ocr.noTextLayer', { percent: scanned })}
          </Callout>
        )}

        {everythingSkipped && (
          <Callout kind="warning" title={t('tools.ocr.alreadyHasTextTitle')}>
            {t('tools.ocr.alreadyHasTextBody')}
          </Callout>
        )}

        {!everythingSkipped && mode === 'searchable' && skipWithText && withText > 0 && (
          <Callout>
            {t('tools.ocr.willSkip', { count: withText, total: targets.length })}
          </Callout>
        )}

        {operation.result && (
          <div className="space-y-3 rounded-xl border border-success-line bg-success-soft p-4">
            <p className="text-sm font-semibold text-success-fg">{t('tools.ocr.doneTitle')}</p>
            <DataRow
              label={t('tools.ocr.wordsFound')}
              value={operation.result.pages.reduce((sum, page) => sum + page.words, 0)}
            />
            <DataRow
              label={t('tools.ocr.pagesProcessed')}
              value={operation.result.pages.filter((page) => !page.skipped).length}
            />
            <DataRow
              label={t('tools.ocr.skippedWithText')}
              value={operation.result.pages.filter((page) => page.skipped).length}
            />
            <DataRow
              label={t('tools.ocr.engine')}
              value={engines.find((item) => item.id === operation.result?.engine)?.name ?? operation.result.engine}
            />
            {meanConfidence !== null && (
              <DataRow label={t('tools.ocr.meanConfidence')} value={`${Math.round(meanConfidence * 100)} %`} />
            )}
            <DataRow label={t('common.time')} value={formatDuration(operation.result.elapsedMs)} />

            {operation.result.text && (
              <details className="mt-2">
                <summary className="cursor-pointer text-xs text-success-fg">
                  {t('tools.ocr.showText')}
                </summary>
                <pre className="mt-2 max-h-64 overflow-auto whitespace-pre-wrap rounded-lg bg-sunken p-3 font-mono text-[11px] leading-relaxed text-secondary">
                  {operation.result.text}
                </pre>
              </details>
            )}

            {operation.result.outcome && (
              <RevealButton path={operation.result.outcome.outputs[0]} />
            )}
          </div>
        )}

        <Section title={t('tools.ocr.whatToDo')}>
          <Segmented
            value={mode}
            onChange={setMode}
            options={[
              { value: 'searchable', label: t('tools.ocr.mode.searchable') },
              { value: 'text', label: t('tools.ocr.mode.text') },
            ]}
          />
        </Section>

        <Section title={t('tools.ocr.engineSection')}>
          <Segmented
            value={engineChoice}
            onChange={(value) => {
              setEngineChoice(value);
              setLanguage('auto');
            }}
            options={[
              { value: 'auto', label: t('common.auto') },
              { value: 'windows', label: 'Windows' },
              { value: 'ppocr', label: 'PP-OCRv5' },
            ]}
          />
          <p className="text-[11px] leading-snug text-faint">
            {t('tools.ocr.engineHint')}
          </p>
        </Section>

        <div className="grid grid-cols-2 gap-3">
          <Field
            label={t('settings.section.language.title')}
            hint={
              engineChoice === 'ppocr'
                ? t('tools.ocr.langHintPpocr')
                : t('tools.ocr.langHintWindows')
            }
          >
            <Select
              value={language}
              onChange={setLanguage}
              options={[{ value: 'auto', label: t('tools.ocr.autoLanguage') }, ...languageOptions]}
            />
          </Field>
          <Field label={t('tools.ocr.resolution')} hint={t('tools.ocr.resolutionHint')}>
            <NumberInput value={dpi} onChange={setDpi} min={150} max={600} step={50} suffix="dpi" />
          </Field>
        </div>

        <PageRangeInput value={range} onChange={setRange} totalPages={active.info.pageCount} />

        <Section title={t('tools.ocr.extraSection')}>
          <Checkbox
            checked={skipWithText}
            onChange={setSkipWithText}
            label={t('tools.ocr.skipWithText')}
            hint={t('tools.ocr.skipWithTextHint')}
          />
          <Checkbox
            checked={preprocess}
            onChange={setPreprocess}
            label={t('tools.ocr.preprocess')}
            hint={t('tools.ocr.preprocessHint')}
          />
          <Checkbox
            checked={deskew}
            onChange={setDeskew}
            label={t('tools.ocr.deskew')}
            hint={t('tools.ocr.deskewHint')}
          />
          <Checkbox
            checked={dropColor}
            onChange={setDropColor}
            label={t('tools.ocr.dropColor')}
            hint={t('tools.ocr.dropColorHint')}
          />
        </Section>

        {engines.length > 0 && (
          <p className="text-[11px] text-faint">
            {engines
              .map(
                (item) =>
                  `${item.name}: ${item.available ? item.languages.join(', ') || '—' : t('tools.ocr.notInstalled')}`,
              )
              .join(' · ')}
          </p>
        )}
      </div>
    </ToolPanel>
  );
}
