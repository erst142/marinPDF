/**
 * Выбор локального ИИ: какая модель переведёт документ.
 *
 * ## Зачем отдельное окно
 *
 * Раньше выбор модели жил двумя местами: раскрывающимся списком в панели
 * перевода (только когда провайдер — «локально») и кнопкой «Выбрать», которая
 * открывала менеджер моделей. Второе место выбора не давало: там можно было
 * только скачать. Человек уходил из окна перевода, возвращался и обнаруживал,
 * что выбрать по-прежнему нечего.
 *
 * Теперь выбор — одно окно: список моделей для текущего направления, у
 * каждой видно, готова ли она и сколько весит; нескачанную можно скачать
 * прямо отсюда, с полосой хода.
 *
 * ## Список задаёт ядро
 *
 * Модели для направления спрашивает ядро: список зависит от того, что уже
 * скачано, и меняется, когда человек что-то скачивает. Свой набор в
 * интерфейсе разошёлся бы с настоящим движком на первой же правке.
 *
 * ## «Автовыбор» — не пустая строка
 *
 * Это отдельная запись: за ней стоит первая готовая модель в порядке
 * приоритета, и человек видит, какая именно сработает.
 */

import clsx from 'clsx';
import { CheckCircle2, Download, Sparkles, X } from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';

import * as api from '../../api/client';
import type { LocalEngine } from '../../api/types';
import { useSettings } from '../../app/settings';
import { useStore } from '../../app/store';
import { useLang } from '../../lang/react';
import {
  Button,
  ProgressBar,
  Spinner,
  formatBytes,
  useEscape,
  useExit,
  useFocusTrap,
} from '../ui';

/** Ход загрузки: сколько байт и сколько всего. */
type Download = { done: number; total: number };

export function LocalAiPicker({
  onClose,
  onManage,
}: {
  onClose: () => void;
  /** Открыть менеджер моделей: из окна выбора туда ходят за недостающими. */
  onManage?: () => void;
}) {
  const { t } = useLang();
  const { notify } = useStore();
  const settings = useSettings();
  // Родитель убирает окно сам, поэтому закрытие отложено: сначала гаснет
  // карточка, и только потом окно исчезает.
  const { closing, requestExit } = useExit();
  const close = useCallback(() => requestExit(onClose), [requestExit, onClose]);
  // Окно держит фокус внутри себя и закрывается по Escape.
  const card = useRef<HTMLDivElement>(null);
  useFocusTrap(card);
  useEscape(close);

  const source = settings.translation.source ?? 'auto';
  const target = settings.translation.target ?? 'ru';
  const chosen = settings.translation.model ?? 'auto';

  const [engines, setEngines] = useState<LocalEngine[] | null>(null);
  const [picked, setPicked] = useState(chosen);
  const [busy, setBusy] = useState<string | null>(null);
  const [downloads, setDownloads] = useState<Record<string, Download>>({});

  const fail = useCallback(
    (title: string, error: unknown) =>
      notify({
        kind: 'error',
        title,
        detail: error instanceof Error ? error.message : String(error),
      }),
    [notify],
  );

  const load = useCallback(async () => {
    try {
      const list = await api.translateLocalEngines(source, target);
      setEngines(list);
    } catch (error) {
      fail(t('tools.ai.listFailed'), error);
      setEngines([]);
    }
  }, [source, target, fail, t]);

  useEffect(() => {
    void load();
  }, [load]);

  // Ход загрузки: полоса под той строкой, которая качается.
  useEffect(() => {
    let stop: (() => void) | undefined;
    api
      .onAiDownloadProgress((event) => {
        setDownloads((current) => ({
          ...current,
          [event.id]: { done: event.doneBytes, total: event.totalBytes },
        }));
      })
      .then((unsubscribe) => {
        stop = unsubscribe;
      })
      .catch(() => undefined);
    return () => stop?.();
  }, []);

  const install = async (engine: LocalEngine) => {
    setBusy(engine.id);
    try {
      await api.aiInstallModel(engine.id, 'translate');
      await load();
    } catch (error) {
      fail(t('tools.model.downloadFailed', { title: engine.title }), error);
    } finally {
      setBusy(null);
      setDownloads((current) => {
        const next = { ...current };
        delete next[engine.id];
        return next;
      });
    }
  };

  const confirm = () => {
    settings.setTranslation({ model: picked === 'auto' ? null : picked });
    close();
  };

  const auto = useMemo(() => engines?.find((engine) => engine.id === 'auto') ?? null, [engines]);

  return (
    <div
      className={clsx(
        'fixed inset-0 z-[60] flex items-center justify-center bg-black/60 p-6',
        closing && 'mp-anim-backdrop-out',
      )}
    >
      <div
        ref={card}
        role="dialog"
        aria-modal="true"
        aria-label={t('tools.picker.title')}
        tabIndex={-1}
        className={clsx(
          'flex max-h-[min(88vh,760px)] w-full max-w-[min(94vw,620px)] flex-col overflow-hidden rounded-2xl border border-line-mid bg-panel shadow-2xl',
          closing ? 'mp-anim-dialog-out' : 'mp-anim-dialog',
        )}
      >
        <header className="flex items-start justify-between gap-4 border-b border-line px-5 py-4">
          <div>
            <h2 className="flex items-center gap-2 text-sm font-semibold text-primary">
              <Sparkles className="h-4 w-4 text-accent-soft-fg" />
              {t('tools.picker.title')}
            </h2>
            <p className="mt-1 text-[11px] leading-relaxed text-muted">
              {t('tools.picker.description')}
            </p>
          </div>
          <button
            type="button"
            aria-label={t('common.close')}
            onClick={close}
            className="rounded-lg p-1.5 text-muted transition-colors hover:bg-raised hover:text-primary"
          >
            <X className="h-4 w-4" />
          </button>
        </header>

        <div className="min-h-0 flex-1 overflow-y-auto px-5 py-4">
          {engines === null && (
            <div className="flex items-center gap-2 text-xs text-muted">
              <Spinner /> {t('tools.picker.loading')}
            </div>
          )}

          {engines !== null && (
            <div className="space-y-2">
              {engines.map((engine) => {
                const download = downloads[engine.id];
                const isAuto = engine.id === 'auto';
                const meta = isAuto
                  ? engine.model
                    ? t('tools.picker.autoWillRun', { engine: engine.engine, model: engine.model })
                    : t('tools.picker.noDownloadedModel')
                  : `${engine.engine} · ${engine.direction} · ${
                      engine.ready ? t('tools.model.ready') : t('tools.model.notDownloaded')
                    }`;
                return (
                  <label
                    key={engine.id}
                    className={clsx(
                      'flex cursor-pointer items-start gap-3 rounded-xl border px-3 py-2.5 transition-colors',
                      picked === engine.id
                        ? 'border-accent-line bg-accent-soft/40'
                        : 'border-line bg-base hover:border-line-mid',
                    )}
                  >
                    <input
                      type="radio"
                      name="local-ai"
                      className="sr-only"
                      checked={picked === engine.id}
                      onChange={() => setPicked(engine.id)}
                    />
                    <span
                      aria-hidden
                      className={clsx(
                        'mt-0.5 h-4 w-4 shrink-0 rounded-full border transition-colors',
                        picked === engine.id
                          ? 'border-accent bg-accent shadow-[inset_0_0_0_3px_var(--panel)]'
                          : 'border-line-strong',
                      )}
                    />
                    <span className="min-w-0 flex-1">
                      <span className="flex flex-wrap items-baseline gap-x-2">
                        <span className="text-xs font-medium text-primary">
                          {isAuto ? t('tools.model.auto') : engine.title}
                        </span>
                        {engine.sizeBytes > 0 && (
                          <span className="text-[10px] text-faint">{formatBytes(engine.sizeBytes)}</span>
                        )}
                      </span>
                      <span className="mt-0.5 block text-[11px] leading-snug text-muted">{meta}</span>
                      {download && (
                        <span className="mt-2 block">
                          <ProgressBar
                            value={download.total > 0 ? download.done / download.total : 0}
                            label={t('tools.model.downloading')}
                            right={
                              download.total > 0
                                ? t('tools.model.bytesOf', {
                                    done: formatBytes(download.done),
                                    total: formatBytes(download.total),
                                  })
                                : formatBytes(download.done)
                            }
                          />
                        </span>
                      )}
                    </span>
                    <span className="flex shrink-0 items-center gap-1.5">
                      {engine.ready && (
                        <span title={t('tools.model.downloaded')} className="text-success-fg">
                          <CheckCircle2 className="h-4 w-4" />
                        </span>
                      )}
                      {!isAuto && !engine.ready && (
                        <Button
                          variant="secondary"
                          icon={<Download className="h-3.5 w-3.5" />}
                          loading={busy === engine.id}
                          disabled={busy !== null}
                          onClick={() => void install(engine)}
                        >
                          {t('common.download')}
                        </Button>
                      )}
                    </span>
                  </label>
                );
              })}
            </div>
          )}

          {auto && !auto.ready && engines !== null && (
            <p className="mt-3 rounded-lg border border-warning-line bg-warning-soft px-3 py-2 text-[11px] leading-relaxed text-warning-fg">
              {auto.hint}
            </p>
          )}
        </div>

        <footer className="flex items-center justify-between gap-3 border-t border-line bg-sunken px-5 py-3">
          {onManage ? (
            <button
              type="button"
              onClick={onManage}
              className="text-[11px] text-muted transition-colors hover:text-primary"
            >
              {t('tools.picker.openManager')}
            </button>
          ) : (
            <span />
          )}
          <div className="flex items-center gap-2">
            <Button variant="secondary" onClick={close}>
              {t('common.cancel')}
            </Button>
            <Button variant="primary" onClick={confirm} disabled={engines === null}>
              {t('tools.picker.choose')}
            </Button>
          </div>
        </footer>
      </div>
    </div>
  );
}
