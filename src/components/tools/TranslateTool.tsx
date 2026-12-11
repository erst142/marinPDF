/**
 * Перевод документа целиком с сохранением вёрстки.
 *
 * Служба задаётся один раз в «Модели и службы ИИ» и живёт там же, где ключи.
 * Языки — здесь же, наверху панели: документы приходят на разных языках, и
 * ходить за направлением в настройки на каждый файл было бы нелепо. Выбор
 * общий с всплывающим переводом — это одна настройка, а не две.
 *
 * Из пределов подгонки наружу выведены два: насколько можно уменьшить кегль
 * и можно ли выходить в пустые поля. Трекинг и горизонтальный масштаб — тоже
 * уступки, но слишком технические, чтобы решать их за каждым документом;
 * их предел задаёт ядро.
 *
 * Отчёт после перевода — не украшение. Абзацы с формулами не переводятся, а
 * длинный перевод не всегда влезает в исходную рамку; пользователь должен
 * увидеть список таких мест, а не искать их глазами по всему файлу.
 *
 * Панель собрана на общем `ToolPanel`: одно главное действие («Перевести»),
 * ошибка видна в теле, остановка честная — перевод в ядре отменяется, и
 * кнопка «Остановить» появляется только на время работы.
 */

import clsx from 'clsx';
import { AlertTriangle, Languages, Settings2, Sparkles } from 'lucide-react';
import { useEffect, useState } from 'react';

import * as api from '../../api/client';
import { LANGUAGES, SOURCE_LANGUAGES } from '../../app/languages';
import { useSettings } from '../../app/settings';
import { useStore } from '../../app/store';
import type { Translate } from '../../lang/core';
import { useLang } from '../../lang/react';
import type { DocumentTranslationReport, LocalEngine, TranslatedBlockReport } from '../../api/types';
import {
  Button,
  Callout,
  DataRow,
  Field,
  NumberInput,
  PageRangeInput,
  Section,
  Select,
  Switch,
} from '../ui';
import { OutcomeSummary, ToolPanel, actionKey, sourceOf, useOperation } from './common';
import { LocalAiPicker } from './LocalAiPicker';

const percent = (value: number) => `${Math.round(value * 100)} %`;

/**
 * Чем пришлось поступиться ради абзаца — по-человечески.
 *
 * Показывается рядом с абзацем в разборе, чтобы было видно не только
 * «не поместился», но и цену, за которую поместился: заметное сжатие стоит
 * проверить глазами.
 */
function fitNote(block: TranslatedBlockReport, t: Translate): string | null {
  switch (block.stage) {
    case 'leading':
      return t('tools.translate.fitLeading');
    case 'tracking':
      return t('tools.translate.fitTracking');
    case 'horizontal':
      return t('tools.translate.fitHorizontal', { width: percent(block.horizontal) });
    case 'font-size':
      return t('tools.translate.fitFontSize', {
        size: percent(block.fontScale),
        width: percent(block.horizontal),
      });
    case 'overflow':
      return t('tools.translate.fitOverflow', { points: Math.round(block.expandedBy) });
    default:
      return null;
  }
}

export function TranslateTool({ onClose }: { onClose: () => void }) {
  const { t } = useLang();
  const { active, notify, setTool } = useStore();
  const settings = useSettings();
  const operation = useOperation<DocumentTranslationReport>();

  const provider = settings.translation.provider ?? 'local';
  const source = settings.translation.source ?? 'auto';
  const target = settings.translation.target ?? 'ru';

  const [range, setRange] = useState('');
  // Кегль — третья уступка из четырёх, после трекинга и сжатия по ширине.
  // Больше чем на 15 % его не уменьшаем: дальше перевод заметно мельче
  // соседнего текста, и честнее выйти в поля или показать переполнение.
  const [minScale, setMinScale] = useState(88);
  const [allowMargins, setAllowMargins] = useState(true);
  const [progress, setProgress] = useState<{
    warming: boolean;
    done: number;
    total: number;
    page: number;
    engine: string | null;
  } | null>(null);
  const [jobId] = useState(() => `translate-${Date.now()}`);
  // Имя подключённой службы — чтобы человек видел, куда уйдёт текст.
  const [serviceTitle, setServiceTitle] = useState<string | null>(null);
  const endpointId = settings.translation.provider === 'custom' ? settings.translation.endpointId : null;
  // Локальные модели: что выбрать и кто сработает. Список зависит от
  // скачанного, поэтому он запрашивается, а не хранится в настройках.
  const [engines, setEngines] = useState<LocalEngine[]>([]);
  // Окно выбора локального ИИ: список моделей живёт в одном месте, а не
  // размазан по панели и менеджеру.
  const [picker, setPicker] = useState(false);

  useEffect(() => {
    if (!endpointId) {
      setServiceTitle(null);
      return;
    }
    let cancelled = false;
    api
      .aiGetEndpoint(endpointId)
      .then((endpoint) => {
        if (!cancelled) setServiceTitle(endpoint?.title ?? null);
      })
      .catch(() => {
        if (!cancelled) setServiceTitle(null);
      });
    return () => {
      cancelled = true;
    };
  }, [endpointId]);

  useEffect(() => {
    let stop: (() => void) | undefined;
    api
      .onTranslationProgress((event) => {
        if (event.jobId === jobId) {
          setProgress({
            warming: event.phase === 'warming-up',
            done: event.done,
            total: event.total,
            page: event.page,
            engine: event.engine ?? null,
          });
        }
      })
      .then((unsubscribe) => {
        stop = unsubscribe;
      })
      .catch(() => undefined);
    return () => stop?.();
  }, [jobId]);

  // Модели для направления: спрашиваем ядро, потому что список зависит от
  // того, что скачано, и меняется, когда человек что-то скачивает.
  useEffect(() => {
    if (provider !== 'local') {
      setEngines([]);
      return;
    }
    let cancelled = false;
    api
      .translateLocalEngines(source, target)
      .then((list) => {
        if (!cancelled) setEngines(list);
      })
      .catch(() => {
        if (!cancelled) setEngines([]);
      });
    return () => {
      cancelled = true;
    };
  }, [provider, source, target]);

  if (!active?.info) return null;

  // Выбранная модель и та, что сработает на самом деле.
  const selectedModel = settings.translation.model ?? 'auto';
  const chosenEngine =
    engines.find((engine) => engine.id === selectedModel) ?? engines.find((engine) => engine.id === 'auto') ?? null;

  const run = async () => {
    const suggestion = await api.suggestOutput(active.originalPath, t('tools.translate.outputSuffix'), 'pdf');
    const output = await api.pickSavePath(suggestion);
    if (!output) return;

    setProgress({ warming: false, done: 0, total: 0, page: 0, engine: null });
    const report = await operation.run(() =>
      api.translateDocument(
        sourceOf(active),
        {
          config: settings.translation,
          pages: range.trim() || null,
          fit: { minFontScale: minScale / 100, allowOverflow: allowMargins },
        },
        output,
        jobId,
      ),
    );
    setProgress(null);

    if (report) {
      notify({
        kind: 'success',
        title: t('tools.translate.doneTitle'),
        detail:
          (report.engine ? t('tools.translate.enginePrefix', { engine: report.engine }) : '') +
          t('tools.translate.blocksCount', { count: report.translatedBlocks }) +
          (report.expandedBlocks > 0
            ? t('tools.translate.expandedBlocks', { count: report.expandedBlocks })
            : '') +
          (report.overflowBlocks > 0
            ? t('tools.translate.overflowBlocks', { count: report.overflowBlocks })
            : ''),
        outputs: report.outcome.outputs,
      });
    }
  };

  // Отмена есть: ядро умеет остановить перевод по заданию. Значит, кнопка
  // «Остановить» в подвале панели — не враньё.
  const cancel = () => {
    void api.cancelTranslation(jobId).catch(() => undefined);
  };

  return (
    <>
      <ToolPanel
        wide
        title={t('catalog.tool.translate.title')}
      description={t('tools.translate.description')}
      icon={<Languages className="h-3.5 w-3.5" />}
      operation={operation}
      onRun={run}
      onClose={onClose}
      onStop={cancel}
      runLabel={actionKey('translate')}
      progress={
        progress && !progress.warming && progress.total > 0
          ? {
              value: progress.done / progress.total,
              label:
                t('tools.translate.progressLabel', {
                  done: progress.done,
                  total: progress.total,
                }) +
                (progress.page > 0 ? t('tools.translate.progressPage', { page: progress.page }) : ''),
            }
          : undefined
      }
    >
      <div className="space-y-5">
        {/* Кто переводит — выбор модели, а не только «локально или в сеть».
            Движок и модель дают разный перевод одного и того же текста, и
            человек должен видеть, какая из них сработает. Выбор — отдельное
            окно: список моделей в двух местах разошёлся бы с ядром. */}
        <div className="flex items-center justify-between gap-3 rounded-xl border border-line bg-base p-3">
          <div className="min-w-0">
            <p className="flex items-center gap-2 text-xs font-medium text-primary">
              <Languages className="h-3.5 w-3.5 text-accent-soft-fg" />
              {provider === 'local'
                ? (chosenEngine
                    ? `${chosenEngine.engine} — ${chosenEngine.model}`
                    : t('tools.provider.localModel'))
                : serviceTitle ??
                  (endpointId ? t('tools.provider.serviceNotFound') : t('tools.provider.cloudService'))}
            </p>
            <p className="mt-0.5 text-[11px] text-muted">
              {provider === 'local'
                ? t('tools.provider.textStaysLocal')
                : t('tools.provider.textGoesToService')}
            </p>
          </div>
          {provider === 'local' ? (
            <Button
              variant="secondary"
              icon={<Sparkles className="h-3.5 w-3.5" />}
              onClick={() => setPicker(true)}
            >
              {t('tools.translate.chooseModel')}
            </Button>
          ) : (
            <Button
              variant="secondary"
              icon={<Settings2 className="h-3.5 w-3.5" />}
              onClick={() => setTool('models')}
            >
              {t('tools.translate.service')}
            </Button>
          )}
        </div>

        <div className="grid grid-cols-2 gap-3">
          <Field label={t('tools.translate.fromLanguage')}>
            <Select
              value={source}
              onChange={(value) => settings.setTranslation({ source: value })}
              options={SOURCE_LANGUAGES.map((item) => ({ value: item.code, label: t(item.label) }))}
            />
          </Field>
          <Field label={t('tools.translate.toLanguage')}>
            <Select
              value={target}
              onChange={(value) => settings.setTranslation({ target: value })}
              options={LANGUAGES.map((item) => ({ value: item.code, label: t(item.label) }))}
            />
          </Field>
        </div>
        {source !== 'auto' && source === target && (
          <Callout kind="warning">{t('tools.translate.sameLanguage')}</Callout>
        )}

        {provider === 'local' && chosenEngine && !chosenEngine.ready && (
          <Callout kind="warning" title={t('tools.translate.modelNotDownloadedTitle')}>
            {chosenEngine.hint}
          </Callout>
        )}

        {(active.info.scannedRatio ?? 0) > 0.5 && (
          <Callout kind="warning" title={t('tools.translate.noTextLayerTitle')}>
            {t('tools.translate.noTextLayerBody')}
          </Callout>
        )}

        {/* Прогрев — отдельное состояние, а не нулевой процент: локальный
            сервер поднимает модель минутами, и застывшая полоса выглядела бы
            зависанием. Счётчика здесь нет, потому что сервер хода не сообщает. */}
        {progress?.warming && (
          <div className="rounded-xl border border-accent-line bg-accent-soft p-3">
            <p className="mb-2 text-[11px] text-accent-soft-fg">{t('dialogs.translate.warming')}</p>
            <p className="mb-2 text-[10px] leading-snug text-muted">
              {t('tools.translate.warmingHint')}
            </p>
            <div className="h-1 overflow-hidden rounded-full bg-panel">
              <div className="h-full w-full animate-pulse bg-accent-strong" />
            </div>
          </div>
        )}

        {operation.result && (
          <>
            {/* Сводка по файлу — общая для всех операций: «Показать в папке»
                и список созданного живут в ней, а не повторяются здесь. */}
            <OutcomeSummary
              outcome={operation.result.outcome}
              extra={
                <>
                  <DataRow
                    label={t('tools.translate.translatedRows')}
                    value={operation.result.translatedBlocks}
                  />
                  <DataRow label={t('tools.translate.skipped')} value={operation.result.skippedBlocks} />
                  <DataRow
                    label={t('tools.translate.direction')}
                    value={`${operation.result.source} → ${operation.result.target}`}
                  />
                  {operation.result.engine && (
                    <DataRow label={t('tools.translate.translatedBy')} value={operation.result.engine} />
                  )}
                </>
              }
            />

            {operation.result.expandedBlocks > 0 && (
              <Callout title={t('tools.translate.expandedTitle')}>
                {t('tools.translate.expandedBody', { count: operation.result.expandedBlocks })}
              </Callout>
            )}

            {operation.result.overflowBlocks > 0 && (
              <Callout kind="warning" title={t('tools.translate.overflowTitle')}>
                {t('tools.translate.overflowBody', { count: operation.result.overflowBlocks })}
              </Callout>
            )}

            <details className="rounded-xl border border-line bg-base p-3">
              <summary className="cursor-pointer text-xs font-medium text-secondary">
                {t('tools.translate.showBreakdown')}
              </summary>
              <div className="mt-2 max-h-72 space-y-2 overflow-auto rounded-lg bg-sunken p-3">
                {operation.result.blocks.slice(0, 200).map((block, index) => (
                  <div
                    key={index}
                    className={clsx(
                      'border-l-2 pl-2 text-[11px] leading-relaxed',
                      block.skipped
                        ? 'border-line-mid text-faint'
                        : block.overflow
                          ? 'border-warning-line text-secondary'
                          : 'border-success-line text-secondary',
                    )}
                  >
                    <p className="flex items-center gap-1.5 text-[10px] text-faint">
                      {t('tools.translate.pageShort', { page: block.page })}
                      {block.skipped && (
                        <span>
                          {t('tools.translate.skippedReason', {
                            reason: block.reason ?? t('tools.translate.noReason'),
                          })}
                        </span>
                      )}
                      {block.overflow ? (
                        <span className="flex items-center gap-1 text-warning-fg">
                          <AlertTriangle className="h-3.5 w-3.5" />
                          {t('tools.translate.didNotFit')}
                        </span>
                      ) : (
                        fitNote(block, t) && <span>· {fitNote(block, t)}</span>
                      )}
                    </p>
                    <p className="text-muted">{block.original}</p>
                    {block.translated && <p className="text-primary">{block.translated}</p>}
                  </div>
                ))}
              </div>
            </details>
          </>
        )}

        <PageRangeInput value={range} onChange={setRange} totalPages={active.info.pageCount} />

        <Section title={t('tools.translate.fitSection')}>
          <Field
            label={t('tools.translate.minFontSize')}
            hint={t('tools.translate.minFontSizeHint')}
          >
            <NumberInput
              value={minScale}
              onChange={setMinScale}
              min={85}
              max={100}
              step={1}
              suffix="%"
            />
          </Field>
          <Switch
            checked={allowMargins}
            onChange={setAllowMargins}
            label={t('tools.translate.allowMargins')}
            hint={t('tools.translate.allowMarginsHint')}
          />
        </Section>

        <Callout>{t('tools.translate.note')}</Callout>
      </div>
    </ToolPanel>
      {picker && (
        <LocalAiPicker
          onClose={() => setPicker(false)}
          onManage={() => {
            setPicker(false);
            setTool('models');
          }}
        />
      )}
    </>
  );
}
