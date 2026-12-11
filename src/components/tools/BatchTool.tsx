/**
 * Пакетная обработка: цепочка действий для папки документов.
 */

import { AlertTriangle, ArrowDown, ArrowUp, FolderPlus, Plus, Sparkles, X } from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';

import * as api from '../../api/client';
import type {
  BatchAnswer,
  BatchProgress,
  BatchQuestion,
  BatchReport,
  BatchStep,
  CompressLevel,
  OnError,
} from '../../api/types';
import { useStore } from '../../app/store';
import type { MessageKey } from '../../lang/areas';
import { useLang } from '../../lang/react';
import {
  Badge,
  Button,
  Callout,
  Checkbox,
  DataRow,
  Dialog,
  EmptyState,
  Field,
  IconButton,
  NumberInput,
  ProgressBar,
  Section,
  Segmented,
  Select,
  TextInput,
  formatBytes,
  formatDuration,
} from '../ui';
import { RevealButton, ToolPanel, actionKey, baseName, useOperation } from './common';
import { t as translate } from '../../lang/core';

interface ToolProps {
  onClose: () => void;
}

/** Действия, доступные в конвейере, и их настройки по умолчанию. */
const STEP_LIBRARY: { op: BatchStep['op']; label: MessageKey; terminal?: boolean }[] = [
  { op: 'compress', label: 'tools.batch.step.compress' },
  { op: 'repair', label: 'tools.batch.step.repair' },
  { op: 'shred-metadata', label: 'tools.batch.step.shredMetadata' },
  { op: 'redact', label: 'tools.batch.step.redact' },
  { op: 'unlock', label: 'tools.batch.step.unlock' },
  { op: 'protect', label: 'tools.batch.step.protect' },
  { op: 'watermark', label: 'tools.batch.step.watermark' },
  { op: 'page-numbers', label: 'tools.batch.step.pageNumbers' },
  { op: 'rotate', label: 'tools.batch.step.rotate' },
  { op: 'to-pdfa', label: 'tools.batch.step.pdfa' },
  { op: 'to-images', label: 'tools.batch.step.toImages', terminal: true },
  { op: 'to-docx', label: 'tools.batch.step.toWord', terminal: true },
  { op: 'to-xlsx', label: 'tools.batch.step.toExcel', terminal: true },
  { op: 'to-text', label: 'tools.batch.step.toText', terminal: true },
];

function makeStep(op: BatchStep['op']): BatchStep {
  switch (op) {
    case 'compress':
      return { op, options: { level: 'balanced' } };
    case 'protect':
      return { op, options: { userPassword: '', algorithm: 'aes256' } };
    case 'watermark':
      return { op, options: { text: translate('tools.common.copyStamp'), opacity: 0.25, rotation: 45, tile: false } };
    case 'rotate':
      return { op, angle: 90, mode: 'relative' };
    case 'redact':
      return { op, options: { presets: ['snils', 'passport-ru', 'inn'] } };
    default:
      return { op } as BatchStep;
  }
}

/** Что делать, когда документ не обработался: пояснение к каждому варианту. */
const ON_ERROR_HINTS: Record<OnError, MessageKey> = {
  ask: 'tools.batch.onError.ask',
  skip: 'tools.batch.onError.skip',
  stop: 'tools.batch.onError.stop',
};

export function BatchTool({ onClose }: ToolProps) {
   const { t } = useLang();
  const { notify } = useStore();
  const operation = useOperation<BatchReport>();
  const [inputs, setInputs] = useState<string[]>([]);
  const [recursive, setRecursive] = useState(false);
  const [outputDir, setOutputDir] = useState('');
  const [suffix, setSuffix] = useState(t('tools.batch.outputSuffix'));
  const [password, setPassword] = useState('');
  const [parallelism, setParallelism] = useState(0);
  const [onError, setOnError] = useState<OnError>('ask');
  const [steps, setSteps] = useState<BatchStep[]>([makeStep('compress')]);
  const [progress, setProgress] = useState<BatchProgress | null>(null);
  // Вопрос по ходу дела: ядро встало на проблемном документе и ждёт решения.
  const [question, setQuestion] = useState<BatchQuestion | null>(null);
  // Вопрос без ответа: если панель закроют, задание остановится — иначе оно
  // простояло бы вечно.
  const pendingRef = useRef(false);
  // «Пропускать и остальные проблемные документы» — ответ сразу на все следующие.
  const [skipAll, setSkipAll] = useState(false);
  const [jobId] = useState(() => `batch-${Date.now()}`);
  const [threads, setThreads] = useState(4);

  useEffect(() => {
    api
      .environment()
      .then((env) => setThreads(env.cpuThreads))
      .catch(() => undefined);
  }, []);

  useEffect(() => {
    let stop: (() => void) | undefined;
    api
      .onBatchProgress((event) => {
        if (event.jobId === jobId) setProgress(event);
      })
      .then((unsubscribe) => (stop = unsubscribe));
    return () => stop?.();
  }, [jobId]);

  useEffect(() => {
    let stop: (() => void) | undefined;
    api
      .onBatchQuestion((event) => {
        if (event.jobId !== jobId) return;
        pendingRef.current = true;
        setSkipAll(false);
        setQuestion(event);
      })
      .then((unsubscribe) => (stop = unsubscribe));
    return () => {
      stop?.();
      if (pendingRef.current) {
        api.answerBatch(jobId, { action: 'stop' }).catch(() => undefined);
      }
    };
  }, [jobId]);

  const terminalIssue = useMemo(() => {
    const index = steps.findIndex(
      (step) => STEP_LIBRARY.find((item) => item.op === step.op)?.terminal,
    );
    return index >= 0 && index !== steps.length - 1;
  }, [steps]);

  const addFolder = async () => {
    const dir = await api.pickDirectory(t('tools.batch.pickFolder'));
    if (dir) setInputs((current) => [...current, dir]);
  };

  const addFiles = async () => {
    const picked = await api.pickFiles([api.PDF_FILTER], true);
    if (picked.length) setInputs((current) => [...current, ...picked]);
  };

  const moveStep = (from: number, to: number) => {
    if (to < 0 || to >= steps.length) return;
    setSteps((current) => {
      const next = [...current];
      const [item] = next.splice(from, 1);
      next.splice(to, 0, item);
      return next;
    });
  };

  const run = async () => {
    setProgress(null);
    setQuestion(null);
    const report = await operation.run(() =>
      api.runBatch(
        {
          inputs,
          recursive,
          outputDir: outputDir || null,
          suffix,
          password: password || null,
          steps,
          parallelism,
          onError,
        },
        jobId,
      ),
    );
    setProgress(null);
    setQuestion(null);
    pendingRef.current = false;
    if (report) {
      notify({
        kind: report.failed > 0 ? 'info' : 'success',
        title: t('tools.batch.processed', { done: report.succeeded, total: report.results.length }),
        detail:
          report.failed > 0
            ? t('tools.batch.withErrors', { count: report.failed })
            : report.skipped > 0
              ? t('tools.batch.skippedCount', { count: report.skipped })
              : formatDuration(report.elapsedMs),
        outputs: report.results.flatMap((item) => item.outputs).slice(0, 1),
      });
    }
  };

  const cancel = () => {
    api.cancelBatch(jobId).catch(() => undefined);
  };

  /** Ответ на вопрос по ходу дела. Пока он не отправлен, задание стоит. */
  const answer = (decision: BatchAnswer) => {
    pendingRef.current = false;
    setQuestion(null);
    api.answerBatch(jobId, decision).catch(() => undefined);
  };

  /** «Заменить»: обработать вместо проблемного документа другой файл. */
  const replaceWith = async () => {
    const [picked] = await api.pickFiles([api.PDF_FILTER], false);
    if (picked) answer({ action: 'replace', path: picked });
  };

  return (
    <ToolPanel
      wide
      title={t('catalog.action.batch')}
      description={t('tools.batch.description')}
      icon={<Sparkles className="h-3.5 w-3.5" />}
      operation={operation}
      onRun={run}
      onClose={onClose}
      // Задание можно остановить: ядро умеет отменять пакет по идентификатору.
      onStop={cancel}
      runLabel={actionKey('batch')}
      disabled={inputs.length === 0 || steps.length === 0 || terminalIssue}
    >
      <div className="space-y-5">
        {/* Ход работы держим в теле панели, а не в подвале: кроме доли там
            есть номер файла и номер шага — без них шкала ничего не говорит. */}
        {progress && (
          <div className="space-y-2 rounded-xl border border-accent-line bg-accent-soft p-4">
            <ProgressBar
              value={progress.fraction}
              label={`${progress.stepLabel}: ${progress.fileName}`}
            />
            <p className="text-[11px] text-secondary">
              {t('tools.batch.progressLine', { file: progress.completedFiles + 1, files: progress.totalFiles, step: progress.stepIndex + 1, steps: progress.totalSteps })}
              {progress.failedFiles > 0 && t('tools.batch.failedFiles', { count: progress.failedFiles })}
            </p>
          </div>
        )}

        {operation.result && (
          <div className="space-y-3 rounded-xl border border-success-line bg-success-soft p-4">
            <p className="text-sm font-semibold text-success-fg">
              {t('tools.batch.done', { done: operation.result.succeeded, total: operation.result.results.length })}
            </p>
            <div>
              <DataRow label={t('common.time')} value={formatDuration(operation.result.elapsedMs)} />
              <DataRow
                label={t('tools.batch.before')}
                value={formatBytes(operation.result.totalSizeBefore)}
              />
              <DataRow
                label={t('tools.batch.after')}
                value={formatBytes(operation.result.totalSizeAfter)}
              />
              {operation.result.cancelled && <DataRow label={t('tools.batch.stopped')} value={t('tools.batch.yes')} />}
            </div>

            {operation.result.failed > 0 && (
              <details>
                <summary className="cursor-pointer text-[11px] text-danger-fg">
                  {t('tools.batch.errors', { count: operation.result.failed })}
                </summary>
                <ul className="mt-2 space-y-1">
                  {operation.result.results
                    .filter((item) => !item.ok && !item.skipped)
                    .map((item) => (
                      <li key={item.input} className="text-[11px] leading-snug text-danger-fg">
                        <span className="font-medium">{baseName(item.input)}</span>: {item.error}
                      </li>
                    ))}
                </ul>
              </details>
            )}

            {operation.result.skipped > 0 && (
              <details>
                <summary className="cursor-pointer text-[11px] text-secondary">
                  {t('tools.batch.skippedList', { count: operation.result.skipped })}
                </summary>
                <ul className="mt-2 space-y-1">
                  {operation.result.results
                    .filter((item) => item.skipped)
                    .map((item) => (
                      <li key={item.input} className="text-[11px] leading-snug text-secondary">
                        <span className="font-medium">{baseName(item.input)}</span>: {item.error}
                      </li>
                    ))}
                </ul>
              </details>
            )}

            {operation.result.results.some((item) => item.replacedWith) && (
              <details>
                <summary className="cursor-pointer text-[11px] text-secondary">
                  {t('tools.batch.replacedFiles')}
                </summary>
                <ul className="mt-2 space-y-1">
                  {operation.result.results
                    .filter((item) => item.replacedWith)
                    .map((item) => (
                      <li key={item.input} className="text-[11px] leading-snug text-secondary">
                        <span className="font-medium">{baseName(item.input)}</span> →{' '}
                        {baseName(item.replacedWith ?? '')}
                      </li>
                    ))}
                </ul>
              </details>
            )}

            {operation.result.results[0]?.outputs[0] && (
              <RevealButton path={operation.result.results[0].outputs[0]} />
            )}
          </div>
        )}

        <Section title={t('tools.batch.whatToProcess')}>
          <div className="flex gap-2">
            <Button icon={<FolderPlus className="h-3.5 w-3.5" />} onClick={addFolder}>
              {t('tools.batch.addFolder')}
            </Button>
            <Button icon={<Plus className="h-3.5 w-3.5" />} onClick={addFiles}>
              {t('tools.batch.addFiles')}
            </Button>
          </div>

          {inputs.length === 0 ? (
            <EmptyState
              icon={<FolderPlus className="h-5 w-5" />}
              title={t('tools.common.emptyList')}
              description={t('tools.batch.emptyDescription')}
            />
          ) : (
            <ul className="max-h-32 space-y-1 overflow-y-auto rounded-lg border border-line p-2">
              {inputs.map((path, index) => (
                <li key={`${path}-${index}`} className="flex items-center gap-2 px-2 py-1">
                  <span className="min-w-0 flex-1 truncate text-xs text-secondary" title={path}>
                    {path}
                  </span>
                  <IconButton
                    size="sm"
                    icon={<X className="h-4 w-4" />}
                    label={t('tools.common.removeFromList')}
                    className="hover:text-danger-fg"
                    onClick={() => setInputs((c) => c.filter((_, i) => i !== index))}
                  />
                </li>
              ))}
            </ul>
          )}

          <Checkbox
            checked={recursive}
            onChange={setRecursive}
            label={t('tools.batch.recursive')}
          />
        </Section>

        <Section title={t('tools.batch.chainSection')}>
          {steps.length === 0 ? (
            <EmptyState
              icon={<Sparkles className="h-5 w-5" />}
              title={t('tools.batch.emptyChainTitle')}
              description={t('tools.batch.emptyChainDescription')}
            />
          ) : (
            <ul className="space-y-2">
              {steps.map((step, index) => {
                const meta = STEP_LIBRARY.find((item) => item.op === step.op);
                return (
                  <li
                    key={index}
                    className="flex items-start gap-3 rounded-xl border border-line bg-base p-3"
                  >
                    <span className="mt-1 w-5 shrink-0 text-center text-[11px] tabular-nums text-faint">
                      {index + 1}
                    </span>

                    <div className="min-w-0 flex-1 space-y-2">
                      <div className="flex items-center gap-2">
                        <span className="text-xs font-medium text-primary">
                          {meta ? t(meta.label) : step.op}
                        </span>
                        {meta?.terminal && <Badge tone="amber">{t('tools.batch.terminal')}</Badge>}
                      </div>

                      <StepSettings
                        step={step}
                        onChange={(next) =>
                          setSteps((current) =>
                            current.map((item, i) => (i === index ? next : item)),
                          )
                        }
                      />
                    </div>

                    <div className="flex shrink-0 flex-col gap-1">
                      <IconButton
                        size="sm"
                        icon={<ArrowUp className="h-4 w-4" />}
                        label={t('tools.common.moveUp')}
                        disabled={index === 0}
                        onClick={() => moveStep(index, index - 1)}
                      />
                      <IconButton
                        size="sm"
                        icon={<ArrowDown className="h-4 w-4" />}
                        label={t('tools.common.moveDown')}
                        disabled={index === steps.length - 1}
                        onClick={() => moveStep(index, index + 1)}
                      />
                      <IconButton
                        size="sm"
                        icon={<X className="h-4 w-4" />}
                        label={t('common.remove')}
                        className="hover:bg-danger-soft hover:text-danger-fg"
                        onClick={() => setSteps((c) => c.filter((_, i) => i !== index))}
                      />
                    </div>
                  </li>
                );
              })}
            </ul>
          )}

          <Select
            value=""
            onChange={(op) => {
              if (op) setSteps((current) => [...current, makeStep(op as BatchStep['op'])]);
            }}
            options={[
              { value: '', label: t('tools.batch.addAction') },
              ...STEP_LIBRARY.map((item) => ({ value: item.op, label: t(item.label) })),
            ]}
          />

          {terminalIssue && (
            <Callout kind="warning">
              {t('tools.batch.terminalWarning')}
            </Callout>
          )}
        </Section>

        <Section title={t('tools.batch.outputSection')}>
          <div className="grid grid-cols-2 gap-3">
            <Field
              label={t('tools.batch.outputFolder')}
              hint={t('tools.batch.outputFolderHint')}
            >
              <div className="flex gap-2">
                <TextInput
                  value={outputDir}
                  onChange={setOutputDir}
                  placeholder={t('tools.batch.originalFolder')}
                />
                <Button
                  onClick={async () => {
                    const dir = await api.pickDirectory(t('tools.batch.pickOutputDir'));
                    if (dir) setOutputDir(dir);
                  }}
                >
                  {t('tools.common.browseEllipsis')}
                </Button>
              </div>
            </Field>
            <Field label={t('tools.batch.nameSuffix')}>
              <TextInput value={suffix} onChange={setSuffix} />
            </Field>
          </div>

          <div className="grid grid-cols-2 gap-3">
            <Field label={t('tools.batch.password')} hint={t('tools.batch.passwordHint')}>
              <TextInput value={password} onChange={setPassword} type="password" />
            </Field>
            <Field
              label={t('tools.batch.parallelism')}
              hint={t('tools.batch.parallelismHint', { count: Math.max(threads - 1, 1) })}
            >
              <NumberInput value={parallelism} onChange={setParallelism} min={0} max={64} />
            </Field>
          </div>

          <Field label={t('tools.batch.onErrorLabel')} hint={t(ON_ERROR_HINTS[onError])}>
            <Segmented
              value={onError}
              onChange={(value) => setOnError(value)}
              options={[
                { value: 'ask', label: t('tools.batch.onErrorAsk') },
                { value: 'skip', label: t('tools.batch.onErrorSkip') },
                { value: 'stop', label: t('tools.batch.onErrorStop') },
              ]}
            />
          </Field>
        </Section>

        {/* Вопрос по ходу дела: ядро встало на проблемном документе и ждёт ответа.
            Закрыть окно без ответа нельзя — иначе задание так и будет стоять. */}
        {question && (
          <Dialog
            title={t('tools.batch.questionTitle')}
            description={t('tools.batch.questionDescription', { file: question.fileName, step: question.stepLabel })}
            icon={<AlertTriangle className="h-4 w-4" />}
            iconTone="warning"
            maxWidth="max-w-lg"
            role="alertdialog"
            dismissOnBackdrop={false}
            closeDisabled
            onClose={() => undefined}
          >
            <div className="space-y-3">
              <p className="text-sm text-secondary">{question.error}</p>
              <p className="text-[11px] leading-snug text-muted">
                {t('tools.batch.questionBody', { file: question.fileIndex + 1, total: question.totalFiles })}
              </p>
              <Checkbox
                checked={skipAll}
                onChange={setSkipAll}
                label={t('tools.batch.skipAll')}
              />
            </div>
            footer={
              <>
                <Button variant="ghost" onClick={() => answer({ action: 'stop' })}>
                  {t('tools.batch.stopJob')}
                </Button>
                <Button onClick={replaceWith}>{t('tools.batch.replaceWith')}</Button>
                <Button
                  variant="primary"
                  autoFocus
                  onClick={() => answer(skipAll ? { action: 'skip-all' } : { action: 'skip' })}
                >
                  {t('tools.batch.skip')}
                </Button>
              </>
            }
          </Dialog>
        )}
      </div>
    </ToolPanel>
  );
}

/** Пояснение к уровню сжатия — без «dpi»: что это за число, знают не все. */
const COMPRESS_HINTS: Record<CompressLevel, MessageKey> = {
  lossless: 'tools.batch.compressHint.lossless',
  balanced: 'tools.batch.compressHint.balanced',
  strong: 'tools.batch.compressHint.strong',
  extreme: 'tools.batch.compressHint.extreme',
};

/** Настройки конкретного шага — показываются только те, что имеют смысл. */
function StepSettings({
  step,
  onChange,
}: {
  step: BatchStep;
  onChange: (step: BatchStep) => void;
}) {
   const { t } = useLang();
  switch (step.op) {
    case 'compress': {
      const level = step.options?.level ?? 'balanced';
      return (
        <>
          <Select
            value={level}
            onChange={(next) =>
              onChange({
                op: 'compress',
                options: { ...step.options, level: next as CompressLevel },
              })
            }
            options={[
              { value: 'lossless', label: t('tools.optimize.level.lossless') },
              { value: 'balanced', label: t('tools.optimize.level.balanced') },
              { value: 'strong', label: t('tools.optimize.level.strong') },
              { value: 'extreme', label: t('tools.optimize.level.extreme') },
            ]}
          />
          <p className="text-[11px] leading-snug text-muted">{t(COMPRESS_HINTS[level])}</p>
        </>
      );
    }

    case 'protect':
      return (
        <TextInput
          value={step.options.userPassword ?? ''}
          onChange={(value) =>
            onChange({ op: 'protect', options: { ...step.options, userPassword: value } })
          }
          type="password"
          placeholder={t('tools.protect.openPasswordPlaceholder')}
        />
      );

    case 'watermark':
      return (
        <TextInput
          value={step.options.text ?? ''}
          onChange={(value) =>
            onChange({ op: 'watermark', options: { ...step.options, text: value } })
          }
          placeholder={t('tools.edit.watermarkTextPlaceholder')}
        />
      );

    case 'rotate':
      return (
        <Select
          value={String(step.angle)}
          onChange={(value) => onChange({ ...step, angle: Number(value) })}
          options={[
            { value: '90', label: t('tools.batch.angle.cw90') },
            { value: '180', label: '180°' },
            { value: '270', label: t('tools.batch.angle.ccw90') },
          ]}
        />
      );

    default:
      return null;
  }
}
