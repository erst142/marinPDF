/**
 * Общая обвязка инструментов.
 *
 * Каждый инструмент устроен одинаково: настройки → запуск → отчёт с
 * возможностью открыть результат. Повторять эту схему в каждом файле было бы
 * и скучно, и опасно — расхождения в обработке ошибок как раз и рождают
 * «в одном месте работает, в другом молча ничего не делает».
 *
 * `ToolPanel` — это сама схема: шапка со значком, тело с настройками, место
 * для ошибки и хода работы, подвал с одним главным действием. Инструмент
 * приносит только свои настройки и то, что делает.
 *
 * Три вещи, которые раньше разъезжались по разным файлам, а теперь решены
 * здесь:
 *
 * * **Ошибка видна в панели.** Раньше она всплывала уведомлением и исчезала
 *   через десять секунд, а панель оставалась открытой и выглядела так, будто
 *   ничего не случилось.
 * * **Главное действие одно** и называется глаголом («Сжать», «Объединить»).
 *   Шестнадцать разных подписей у одного и того же действия раздражали.
 * * **Остановка честная.** Пока операция идёт, подвал говорит «Остановить»
 *   только там, где остановка правда есть; где её нет — кнопка не врёт.
 */

import { FolderSearch, Play, Square } from 'lucide-react';
import { useCallback, useRef, useState, type ReactNode } from 'react';

import * as api from '../../api/client';
import { CoreFailure } from '../../api/client';
import type { OpOutcome } from '../../api/types';
import { actionOf } from '../../app/catalog';
import { revealFile } from '../../app/desktop';
import { useStore, type OpenDocument } from '../../app/store';
import type { MessageKey } from '../../lang/areas';
import { t } from '../../lang/core';
import {
  Button,
  Callout,
  DataRow,
  Panel,
  formatBytes,
  formatDuration,
  pages as pagesLabel,
} from '../ui';

// ---------------------------------------------------------------------------
// Запуск операции
// ---------------------------------------------------------------------------

export interface OperationState<T> {
  run: (task: () => Promise<T>) => Promise<T | null>;
  running: boolean;
  result: T | null;
  error: string | null;
  /** Ссылка на страницу установки, если не хватило внешней программы. */
  missingTool: boolean;
  /** Операцию остановил сам человек: панель показывает это спокойно. */
  cancelled: boolean;
  reset: () => void;
}

/**
 * Оборачивает вызов ядра: следит за состоянием «выполняется», разбирает
 * ошибку и подсказывает интерфейсу, когда показывать ссылку на установку
 * недостающей программы.
 *
 * Отмена — не ошибка: у ядра для неё отдельный код `CANCELLED`. Панель
 * показывает спокойное «Операция остановлена», красного уведомления нет, а
 * результата не остаётся вовсе — человек вернулся к тому, с чего начал.
 */
export function useOperation<T>(): OperationState<T> {
  const { notify } = useStore();
  const [running, setRunning] = useState(false);
  const [result, setResult] = useState<T | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [missingTool, setMissingTool] = useState(false);
  const [cancelled, setCancelled] = useState(false);

  const run = useCallback(
    async (task: () => Promise<T>) => {
      setRunning(true);
      setError(null);
      setMissingTool(false);
      setCancelled(false);
      try {
        const value = await task();
        setResult(value);
        return value;
      } catch (raw) {
        const failure = raw instanceof CoreFailure ? raw : null;
        if (failure?.cancelled) {
          setResult(null);
          setCancelled(true);
          return null;
        }
        const message = failure?.message ?? String(raw);
        setError(message);
        setMissingTool(failure?.needsTool ?? false);
        notify({ kind: 'error', title: t('tools.common.operationFailed'), detail: message });
        return null;
      } finally {
        setRunning(false);
      }
    },
    [notify],
  );

  const reset = useCallback(() => {
    setResult(null);
    setError(null);
    setMissingTool(false);
    setCancelled(false);
  }, []);

  return { run, running, result, error, missingTool, cancelled, reset };
}

/**
 * Задание с отменой: номер для ядра, кнопка «Остановить» и признак, что
 * остановка уже запрошена.
 *
 * Номер уходит в команду ядра и в подписку на ход работы — по нему панель
 * отличает своё задание от чужого. Пока остановка запрошена, кнопка честно
 * говорит об этом и не даёт запустить вторую операцию.
 */
export function useJob() {
  const [id, setId] = useState<string | null>(null);
  const [stopping, setStopping] = useState(false);
  const current = useRef<string | null>(null);

  const begin = useCallback(() => {
    const next = `op-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
    current.current = next;
    setId(next);
    setStopping(false);
    return next;
  }, []);

  const stop = useCallback(() => {
    const jobId = current.current;
    if (!jobId) return;
    setStopping(true);
    void api.cancelJob(jobId).catch(() => undefined);
  }, []);

  const end = useCallback(() => {
    current.current = null;
    setId(null);
    setStopping(false);
  }, []);

  return { id, stopping, begin, stop, end };
}

// ---------------------------------------------------------------------------
// Панель инструмента
// ---------------------------------------------------------------------------

/** Ссылка на страницу загрузки из текста ошибки. */
function downloadUrl(error: string): string | null {
  return error.match(/https?:\/\/\S+/)?.[0]?.replace(/[.,)]+$/, '') ?? null;
}

/**
 * Панель инструмента — общая рамка для всех инструментов.
 *
 * Главное действие одно; подпись у него — глагол. Пока операция идёт,
 * подвал показывает «Остановить», если остановка есть (`onStop`), иначе
 * кнопку закрытия, но с честной подсказкой, что операция дойдёт до конца.
 */
export function ToolPanel<T>({
  title,
  description,
  descriptionText,
  icon,
  operation,
  onRun,
  onClose,
  onStop,
  stopping,
  runLabel,
  disabled,
  wide,
  children,
  footerExtra,
  progress,
}: {
  /** Заголовок панели — ключ словаря: перевод внутри панели. */
  title: MessageKey;
  /** Подпись под заголовком — тоже ключ. */
  description?: MessageKey;
  /** Подпись с подстановками (размер файла и подобное) — уже переведённая. */
  descriptionText?: string;
  /** Значок инструмента — тот же, что на кнопке ленты. */
  icon?: ReactNode;
  operation: OperationState<T>;
  /** Что делает главная кнопка. */
  onRun: () => void;
  /** Закрыть панель. */
  onClose: () => void;
  /** Остановить операцию, если её можно остановить. */
  onStop?: () => void;
  /** Остановка уже запрошена: кнопка говорит об этом и не нажимается снова. */
  stopping?: boolean;
  /** Подпись главного действия: «Сжать», «Объединить». */
  runLabel: string;
  disabled?: boolean;
  wide?: boolean;
  children: ReactNode;
  /** Дополнительные действия в подвале: «Показать в папке» и подобное. */
  footerExtra?: ReactNode;
  /** Ход работы: доля от 0 до 1 и подпись. */
  progress?: { value: number; label?: string };
}) {
  const running = operation.running;
  const url = operation.error ? downloadUrl(operation.error) : null;
  const error = operation.error
    ? {
        message: operation.error,
        hint: operation.missingTool
          ? t('tools.common.missingToolHint')
          : undefined,
        action:
          operation.missingTool && url ? { label: t('tools.common.openDownloadPage'), href: url } : undefined,
      }
    : null;

  return (
    <Panel
      title={t(title)}
      description={descriptionText ?? (description ? t(description) : undefined)}
      icon={icon}
      onClose={onClose}
      wide={wide}
      error={error}
      progress={running ? progress : undefined}
      footer={
        <>
          {footerExtra}
          {running ? (
            onStop ? (
              <Button
                variant="secondary"
                icon={<Square className="h-3.5 w-3.5" />}
                disabled={stopping}
                onClick={onStop}
              >
                {stopping ? t('tools.common.stopping') : t('tools.common.stop')}
              </Button>
            ) : (
              <Button
                variant="ghost"
                title={t('tools.common.cannotStop')}
                onClick={onClose}
              >
                {t('common.close')}
              </Button>
            )
          ) : (
            <Button variant="ghost" onClick={onClose}>
              {t('common.close')}
            </Button>
          )}
          <Button
            variant="primary"
            icon={<Play className="h-3.5 w-3.5" />}
            loading={running}
            disabled={disabled || running}
            onClick={onRun}
          >
            {runLabel}
          </Button>
        </>
      }
    >
      {operation.cancelled && !running && (
        <div className="mb-4">
          <Callout kind="info" title={t('tools.common.operationStopped')}>
            <p>{t('tools.common.cancelledBody')}</p>
          </Callout>
        </div>
      )}

      {children}
    </Panel>
  );
}

// ---------------------------------------------------------------------------
// Отчёты
// ---------------------------------------------------------------------------

/** Кнопка «показать в папке» для готового файла. */
export function RevealButton({ path, label = 'tools.common.reveal' }: { path: string; label?: MessageKey }) {
  const { notify } = useStore();
  return (
    <Button
      variant="ghost"
      icon={<FolderSearch className="h-3.5 w-3.5" />}
      onClick={() => revealFile(path, notify)}
    >
      {t(label)}
    </Button>
  );
}

/**
 * Сводка по результату операции, порождающей файлы.
 *
 * Оформление у всех операций одно: рамка, заголовок «Готово», строки с
 * числами и список созданных файлов.
 */
export function OutcomeSummary({
  outcome,
  extra,
}: {
  outcome: OpOutcome;
  extra?: ReactNode;
}) {
  return (
    <div className="space-y-3 rounded-xl border border-success-line bg-success-soft p-4">
      <p className="text-sm font-semibold text-success-fg">{t('common.done')}</p>

      <div className="space-y-0">
        <DataRow label={t('tools.common.filesCreated')} value={outcome.outputs.length} />
        <DataRow label={t('tools.common.pageCount')} value={pagesLabel(outcome.pageCount)} />
        <DataRow label={t('common.size')} value={formatBytes(outcome.totalSizeBytes)} />
        <DataRow label={t('common.time')} value={formatDuration(outcome.elapsedMs)} />
        {extra}
      </div>

      {outcome.notes.length > 0 && (
        <ul className="space-y-1 text-[11px] leading-relaxed text-success-fg">
          {outcome.notes.map((note, index) => (
            <li key={index}>• {note}</li>
          ))}
        </ul>
      )}

      <div className="max-h-32 space-y-1 overflow-y-auto">
        {outcome.outputs.slice(0, 12).map((path) => (
          <p key={path} className="truncate font-mono text-[11px] text-muted" title={path}>
            {path}
          </p>
        ))}
        {outcome.outputs.length > 12 && (
          <p className="text-[11px] text-faint">{t('tools.common.andMore', { count: outcome.outputs.length - 12 })}</p>
        )}
      </div>

      {outcome.outputs[0] && <RevealButton path={outcome.outputs[0]} />}
    </div>
  );
}

/**
 * Сообщение о том, что не хватает внешней программы.
 *
 * Оставлено для мест, где ошибка показывается отдельно от панели. Внутри
 * панели тот же случай разбирает `ToolPanel`.
 */
export function MissingToolNotice({ error }: { error: string }) {
  const url = downloadUrl(error);
  return (
    <Callout kind="warning" title={t('tools.common.missingToolTitle')}>
      <p>{error}</p>
      {url && (
        <p className="mt-2">
          <a
            href={url}
            target="_blank"
            rel="noreferrer"
            className="font-medium text-warning-fg underline underline-offset-2"
          >
            {t('tools.common.openDownloadPage')}
          </a>
        </p>
      )}
    </Callout>
  );
}

// ---------------------------------------------------------------------------
// Подвал панели
// ---------------------------------------------------------------------------

/**
 * Подвал для панелей, которые не пользуются `ToolPanel`.
 *
 * Составлен по тем же правилам: одно главное действие и кнопка закрытия,
 * которая во время работы не притворяется, что отменяет операцию.
 */
export function RunFooter({
  onCancel,
  onRun,
  running,
  disabled,
  label = 'tools.common.run',
  onStop,
}: {
  onCancel: () => void;
  onRun: () => void;
  running: boolean;
  disabled?: boolean;
  label?: MessageKey;
  /** Остановить операцию, если её можно остановить. */
  onStop?: () => void;
}) {
  return (
    <>
      {running ? (
        onStop ? (
          <Button variant="secondary" icon={<Square className="h-3.5 w-3.5" />} onClick={onStop}>
            {t('tools.common.stop')}
          </Button>
        ) : (
          <Button
            variant="ghost"
            title={t('tools.common.cannotStop')}
            onClick={onCancel}
          >
            {t('common.close')}
          </Button>
        )
      ) : (
        <Button variant="ghost" onClick={onCancel}>
          {t('common.close')}
        </Button>
      )}
      <Button
        variant="primary"
        icon={<Play className="h-3.5 w-3.5" />}
        loading={running}
        disabled={disabled || running}
        onClick={onRun}
      >
        {t(label)}
      </Button>
    </>
  );
}

// ---------------------------------------------------------------------------
// Вспомогательное
// ---------------------------------------------------------------------------

/**
 * Подпись главного действия инструмента.
 *
 * Имя действия живёт в каталоге: одна и та же команда на ленте и в панели
 * инструмента — иначе «Сжать» в двух местах разъехалось бы.
 */
export function actionKey(id: string): string {
  return t(actionOf(id));
}

/** Ссылка на активный документ с учётом введённого пароля. */
export function sourceOf(doc: OpenDocument, pages?: string) {
  return {
    path: doc.path,
    pages: pages?.trim() ? pages.trim() : null,
    password: doc.password ?? null,
  };
}

/** Короткое имя файла из полного пути. */
export function baseName(path: string): string {
  return path.split(/[\\/]/).pop() ?? path;
}
