/**
 * Окно сканирования: устройство, настройки, ход работы.
 *
 * ## Почему отдельное окно
 *
 * Раньше сканирование запускалось кнопкой из панели инструментов и уходило в
 * системный диалог драйвера. Приложение при этом не знало ничего: ни
 * выбранного разрешения — а от него зависит физический размер листа в
 * собранном PDF, — ни хода работы, ни возможности отменить. Здесь всё своё:
 * список устройств из обеих ветвей (WIA и TWAIN), разрешение из того набора,
 * который назвало само устройство, полоса выполнения и отмена.
 *
 * ## Почему разрешения не выдуманы
 *
 * Шесть привычных значений показываются всегда, но недоступные приглушены:
 * ядро спрашивает у аппарата список, и предлагать 1200 dpi там, где предел
 * 600, — значит обещать то, чего не будет. Если устройство молчит, не мешаем
 * пробовать: молчание не равно запрету.
 *
 * ## Про окно драйвера
 *
 * Переключатель «Настройки драйвера» существует не для полноты. Аппаратное
 * выравнивание, пропуск пустых листов, разделение пачки по штрихкоду и прочие
 * возможности потоковых сканеров в общий набор свойств не укладываются, и
 * единственный способ до них добраться — родное окно производителя.
 */

import clsx from 'clsx';
import { Loader2, RefreshCw, ScanLine, Usb } from 'lucide-react';
import { useCallback, useEffect, useRef, useState } from 'react';

import type { MessageKey } from '../lang/areas';
import { useLang } from '../lang/react';

import * as api from '../api/client';
import type {
  ScanColourMode,
  ScanPaperSource,
  ScanProgress,
  ScanReport,
  ScannerBackend,
  ScannerCapabilities,
  ScannerDevice,
  ScannerSupport,
} from '../api/types';
import { useStore } from '../app/store';
import { useSettings } from '../app/settings';
import {
  Button,
  Callout,
  Checkbox,
  Dialog,
  Field,
  IconButton,
  NumberInput,
  ProgressBar,
  Select,
  Spinner,
  useExit,
  TextInput,
  Tooltip,
} from './ui';

/** Разрешения, между которыми выбирают на практике. */
const RESOLUTIONS: { dpi: number; hintKey?: MessageKey }[] = [
  { dpi: 75 },
  { dpi: 100 },
  { dpi: 200 },
  { dpi: 300, hintKey: 'dialogs.scan.dpi.documents' },
  { dpi: 600, hintKey: 'dialogs.scan.dpi.photos' },
  { dpi: 1200 },
];

const COLOURS: { value: ScanColourMode; labelKey: MessageKey; hintKey: MessageKey }[] = [
  { value: 'colour', labelKey: 'dialogs.scan.colour.colour', hintKey: 'dialogs.scan.colour.colourHint' },
  { value: 'grayscale', labelKey: 'dialogs.print.grayHint', hintKey: 'dialogs.scan.colour.grayscaleHint' },
  { value: 'black-and-white', labelKey: 'dialogs.scan.colour.monochrome', hintKey: 'dialogs.scan.colour.monochromeHint' },
];

export function ScanDialog({
  onClose,
  onScanned,
}: {
  onClose: () => void;
  /** Готовые файлы — их подхватывает панель сканирования. */
  /**
   * Готовые листы и разрешение, в котором их приняло устройство.
   *
   * Разрешение здесь не для отчёта: по нему считается физический размер листа,
   * а значит и формат (A4, A3) в собранном документе. Просимое значение для
   * этого не годится — устройство вправе выбрать ближайшее из своего перечня.
   */
  onScanned: (files: string[], dpi: number) => void;
}) {
   const { t } = useLang();
  const { notify } = useStore();
  // Умолчания сканирования — из настроек: разрешение, цветность и источник
  // бумаги человек выбирает один раз, а не перед каждым сеансом.
  const { scan } = useSettings();
  // Родитель убирает окно сам, поэтому закрытие отложено: сначала гаснет
  // карточка, и только потом окно исчезает.
  const { closing, requestExit } = useExit();
  const close = useCallback(() => requestExit(onClose), [requestExit, onClose]);
  const finish = useCallback(
    (files: string[], dpi: number) => requestExit(() => onScanned(files, dpi)),
    [requestExit, onScanned],
  );

  const [support, setSupport] = useState<ScannerSupport | null>(null);
  const [refreshing, setRefreshing] = useState(false);
  const [device, setDevice] = useState<string>('');
  const [caps, setCaps] = useState<ScannerCapabilities | null>(null);
  const [probing, setProbing] = useState(false);

  const [dpi, setDpi] = useState(scan.dpi);
  const [colour, setColour] = useState<ScanColourMode>(scan.colour);
  const [source, setSource] = useState<ScanPaperSource>(scan.source);
  const [pages, setPages] = useState(scan.pages);
  const [nameTemplate, setNameTemplate] = useState(scan.nameTemplate);
  const [nativeUi, setNativeUi] = useState(false);

  const [running, setRunning] = useState(false);
  const [progress, setProgress] = useState<ScanProgress | null>(null);
  const [report, setReport] = useState<ScanReport | null>(null);

  // ---------------------------------------------------------------------
  // Устройства
  // ---------------------------------------------------------------------

  const refresh = useCallback(async () => {
    setRefreshing(true);
    try {
      const found = await api.scannerSupport();
      setSupport(found);
      setDevice((current) => {
        if (current && found.devices.some((entry) => entry.id === current)) return current;
        return found.devices[0]?.id ?? '';
      });
    } catch (error) {
      notify({
        kind: 'error',
        title: t("dialogs.scan.queryFailed"),
        detail: error instanceof Error ? error.message : String(error),
      });
    } finally {
      setRefreshing(false);
    }
  }, [notify, t]);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  // Возможности спрашиваем при каждой смене устройства: у планшета и у
  // протяжного сканера они разные, а у одного и того же аппарата по WIA и по
  // TWAIN — тем более.
  useEffect(() => {
    if (!device) {
      setCaps(null);
      return;
    }
    let cancelled = false;
    setProbing(true);
    api
      .scannerCapabilities(device)
      .then((found) => {
        if (cancelled) return;
        setCaps(found);
        // Подгоняем настройки под то, что аппарат действительно умеет.
        setDpi((current) => pickDpi(current, found));
        setColour((current) =>
          found.colourModes.length === 0 || found.colourModes.includes(current)
            ? current
            : found.colourModes[0],
        );
        setSource((current) => {
          if (current === 'duplex' && !found.hasDuplex) return found.hasFeeder ? 'feeder' : 'flatbed';
          if (current === 'feeder' && !found.hasFeeder) return 'flatbed';
          return current;
        });
      })
      .catch((error: unknown) => {
        if (cancelled) return;
        setCaps(null);
        notify({
          kind: 'error',
          title: t("dialogs.scan.capsFailed"),
          detail: error instanceof Error ? error.message : String(error),
        });
      })
      .finally(() => {
        if (!cancelled) setProbing(false);
      });
    return () => {
      cancelled = true;
    };
  }, [device, notify, t]);

  // ---------------------------------------------------------------------
  // Сканирование
  // ---------------------------------------------------------------------

  // Подписка живёт всё время, пока открыто окно: события приходят из ядра, и
  // подключаться к ним в момент нажатия кнопки — значит гарантированно
  // пропустить первые.
  const stopListening = useRef<(() => void) | null>(null);
  useEffect(() => {
    let alive = true;
    void api.onScanProgress((update) => setProgress(update)).then((stop) => {
      if (alive) stopListening.current = stop;
      else stop();
    });
    return () => {
      alive = false;
      stopListening.current?.();
      stopListening.current = null;
    };
  }, []);

  const start = async () => {
    if (running) return;
    setRunning(true);
    setReport(null);
    setProgress({ page: 1, pagesDone: 0, percent: 0, message: t("dialogs.scan.contacting") });

    try {
      const outcome = await api.scanStart({
        deviceId: device || null,
        dpi,
        colour,
        source,
        pages,
        nameTemplate,
        nativeUi,
      });
      setReport(outcome);

      if (outcome.files.length > 0) {
        finish(outcome.files, outcome.dpi);
      }
      if (outcome.cancelled) {
        notify({
          kind: 'info',
          title: t("dialogs.scan.stopped"),
          detail: outcome.files.length
            ? t('dialogs.scan.gotSheets', { count: outcome.files.length })
            : t("dialogs.scan.noSheets"),
        });
      } else if (outcome.files.length > 0) {
        notify({
          kind: 'success',
          title: t('dialogs.scan.scannedSheets', { count: outcome.files.length }),
          detail: t('dialogs.scan.resolution', { dpi: outcome.dpi }),
        });
      }
    } catch (error) {
      notify({
        kind: 'error',
        title: t("dialogs.scan.failed"),
        detail: error instanceof Error ? error.message : String(error),
      });
    } finally {
      setRunning(false);
      setProgress(null);
    }
  };

  const stop = async () => {
    try {
      await api.scanCancel();
    } catch {
      // Отменять нечего — задание уже закончилось.
    }
  };

  // ---------------------------------------------------------------------
  // Отрисовка
  // ---------------------------------------------------------------------

  const devices = support?.devices ?? [];
  const chosen = devices.find((entry) => entry.id === device) ?? null;
  const feederAvailable = caps?.hasFeeder ?? false;
  const duplexAvailable = caps?.hasDuplex ?? false;

  return (
    <Dialog
      title={t("dialogs.scan.title")}
      icon={<ScanLine className="h-5 w-5" />}
      closing={closing}
      onClose={close}
      closeDisabled={running}
      bodyClassName="grid min-h-0 flex-1 grid-cols-[260px_1fr] overflow-hidden"
      footer={
        <>
          {running && (
            <div className="w-full space-y-1.5">
              {/* Полоса ждёт долю, а не проценты. */}
              <ProgressBar
                value={(progress?.percent ?? 0) / 100}
                label={progress?.message ?? t("dialogs.docScanner.title")}
              />
              <p className="text-[11px] text-muted">
                {t('dialogs.scan.doneSheetsLabel')}{progress?.pagesDone ?? 0}
                {progress?.page ? t('dialogs.scan.sheetInProgress', { page: progress.page }) : ''}
              </p>
            </div>
          )}

          <div className="flex w-full items-center justify-end gap-2">
            {running ? (
              <>
                <span className="mr-auto flex items-center gap-1.5 text-[11px] text-muted">
                  <Loader2 className="h-3.5 w-3.5 mp-spin" />
                  {t('dialogs.scan.stopHint')}</span>
                <Button variant="ghost" onClick={() => void stop()}>
                  {t('tools.common.stop')}</Button>
              </>
            ) : (
              <>
                <Button variant="ghost" onClick={close}>
                  {t('common.close')}</Button>
                <Button
                  variant="primary"
                  icon={<ScanLine className="h-3.5 w-3.5" />}
                  disabled={!support?.available || devices.length === 0}
                  onClick={() => void start()}
                >
                  {t('catalog.action.scan')}</Button>
              </>
            )}
          </div>
        </>
      }
    >
        <div className="grid min-h-0 flex-1 grid-cols-[260px_1fr] overflow-hidden">
          {/* --- Устройства --- */}
          <div className="flex min-h-0 flex-col border-r border-line bg-sunken">
            <div className="flex items-center justify-between px-4 py-2">
              <span className="text-[11px] font-semibold uppercase tracking-wider text-muted">
                {t('dialogs.scan.device')}</span>
              <IconButton
                icon={<RefreshCw className={clsx('h-3.5 w-3.5', refreshing && 'mp-spin')} />}
                label={t("dialogs.scan.refresh")}
                size="sm"
                onClick={() => void refresh()}
                disabled={refreshing || running}
              />
            </div>

            <div className="min-h-0 flex-1 space-y-1 overflow-y-auto px-3 pb-3">
              {devices.length === 0 && !refreshing && (
                <p className="px-1 py-4 text-[11px] leading-relaxed text-faint">
                  {t('dialogs.scan.noScanners')}</p>
              )}
              {devices.map((entry) => (
                <DeviceRow
                  key={entry.id}
                  device={entry}
                  selected={entry.id === device}
                  disabled={running}
                  onSelect={() => setDevice(entry.id)}
                />
              ))}
            </div>

            {/* Что ответила каждая ветвь: почему пусто — не менее важно, чем
                то, что нашлось. */}
            {support?.backendNotes?.some((entry) => entry.note) && (
              <div className="space-y-1 border-t border-line px-4 py-2">
                {support.backendNotes.map((entry) => (
                  <p key={entry.backend} className="text-[10px] leading-snug text-faint">
                    <span className="font-semibold uppercase">{entry.backend}</span>:{' '}
                    {entry.note ?? t('dialogs.scan.devices', { count: entry.devices })}
                  </p>
                ))}
              </div>
            )}
          </div>

          {/* --- Настройки --- */}
          <div className="min-h-0 space-y-4 overflow-y-auto px-5 py-4">
            {probing && (
              <p className="flex items-center gap-2 text-[11px] text-muted">
                <Spinner className="h-3.5 w-3.5" />
                {t('dialogs.scan.askingCaps')}</p>
            )}

            <div className="space-y-1.5">
              <span className="text-[11px] font-semibold uppercase tracking-wider text-muted">
                {t('tools.ocr.resolution')}</span>
              <div className="grid grid-cols-3 gap-1.5">
                {RESOLUTIONS.map((option) => {
                  const supported = !caps || supportsDpi(caps, option.dpi);
                  return (
                    <Tooltip
                      key={option.dpi}
                      label={
                        supported
                          ? (option.hintKey ? t(option.hintKey) : `${option.dpi} dpi`)
                          : t('dialogs.scan.unsupportedDpi', { dpi: option.dpi })
                      }
                      className="block"
                    >
                      <button
                        type="button"
                        disabled={running || !supported}
                        onClick={() => setDpi(option.dpi)}
                        className={clsx(
                          'w-full rounded-lg border px-2 py-2 text-left transition-colors',
                          !supported
                            ? 'cursor-not-allowed border-line bg-sunken text-disabled'
                            : dpi === option.dpi
                              ? 'border-success-line bg-success-soft text-success-fg'
                              : 'border-line bg-base text-secondary hover:border-line-mid',
                        )}
                      >
                        <span className="block text-xs font-medium tabular-nums">
                          {option.dpi} DPI
                        </span>
                        {option.hintKey && (
                          <span className="mt-0.5 block text-[10px] leading-snug opacity-70">
                            {t(option.hintKey)}
                          </span>
                        )}
                      </button>
                    </Tooltip>
                  );
                })}
              </div>
              {caps && caps.resolutionRange && (
                <p className="text-[10px] text-faint">
                  {t('dialogs.scan.dpiRangeFrom', { min: caps.resolutionRange.min })}{' '}
                  {caps.resolutionRange.max} dpi.
                </p>
              )}
            </div>

            <div className="space-y-1.5">
              <span className="text-[11px] font-semibold uppercase tracking-wider text-muted">
                {t('settings.scan.colour.label')}</span>
              <div className="grid grid-cols-3 gap-1.5">
                {COLOURS.map((option) => {
                  const supported =
                    !caps || caps.colourModes.length === 0 || caps.colourModes.includes(option.value);
                  return (
                    <Tooltip
                      key={option.value}
                      label={supported ? t(option.hintKey) : t("dialogs.scan.unsupportedColour")}
                      className="block"
                    >
                      <button
                        type="button"
                        disabled={running || !supported}
                        onClick={() => setColour(option.value)}
                        className={clsx(
                          'w-full rounded-lg border px-2 py-2 text-left transition-colors',
                          !supported
                            ? 'cursor-not-allowed border-line bg-sunken text-disabled'
                            : colour === option.value
                              ? 'border-success-line bg-success-soft text-success-fg'
                              : 'border-line bg-base text-secondary hover:border-line-mid',
                        )}
                      >
                        <span className="block text-xs font-medium">{t(option.labelKey)}</span>
                        <span className="mt-0.5 block text-[10px] leading-snug opacity-70">
                          {t(option.hintKey)}
                        </span>
                      </button>
                    </Tooltip>
                  );
                })}
              </div>
            </div>

            <div className="grid grid-cols-2 gap-3">
              <Field label={t("dialogs.scan.source")}>
                <Select
                  value={source}
                  onChange={(value) => setSource(value as ScanPaperSource)}
                  options={[
                    { value: 'flatbed', label: t("dialogs.scan.source.flatbed") },
                    ...(feederAvailable
                      ? [{ value: 'feeder', label: t("dialogs.scan.source.feeder") }]
                      : []),
                    ...(duplexAvailable
                      ? [{ value: 'duplex', label: t("dialogs.scan.source.duplex") }]
                      : []),
                  ]}
                />
              </Field>
              <Field
                label={t("dialogs.scan.sheets")}
                hint={t("dialogs.scan.sheetsHint")}
              >
                <NumberInput
                  value={pages}
                  onChange={setPages}
                  min={0}
                  max={999}
                  disabled={source === 'flatbed'}
                />
              </Field>
            </div>

            <Field
              label={t("dialogs.scan.nameTemplate")}
              hint={t("dialogs.scan.nameTemplateHint")}
            >
              <TextInput value={nameTemplate} onChange={setNameTemplate} />
            </Field>

            {(caps?.hasNativeUi ?? true) && (
              <Checkbox
                checked={nativeUi}
                onChange={setNativeUi}
                label={t("dialogs.scan.nativeUi")}
                hint={t("dialogs.scan.nativeUiHint")}
              />
            )}

            {/*
              Окно драйвера сканирует само, и настройки выше до устройства не
              доходят — ни на одной из двух ветвей. Промолчать об этом значит
              дать человеку выставить разрешение, получить другое и считать
              виноватой программу.
            */}
            {nativeUi && (
              <Callout kind="info">
                {t('dialogs.scan.driverWindowHint')}</Callout>
            )}

            {chosen?.backend === 'twain' && (
              <Callout kind="info">
                {t('dialogs.scan.twainHint')}</Callout>
            )}

            {caps?.notes.map((note, index) => (
              <p key={index} className="text-[11px] text-warning-fg">
                {note}
              </p>
            ))}

            {report && report.notes.length > 0 && (
              <Callout kind="warning">
                {report.notes.map((note, index) => (
                  <p key={index}>{note}</p>
                ))}
              </Callout>
            )}
          </div>
        </div>
    </Dialog>
  );
}

/** Как протокол называется в интерфейсе. */
function protocolLabel(backend: ScannerBackend): string {
  return backend === 'wia' ? 'WIA' : 'TWAIN';
}

/** Строка списка устройств: метка протокола, имя и производитель. */
function DeviceRow({
  device,
  selected,
  disabled,
  onSelect,
}: {
  device: ScannerDevice;
  selected: boolean;
  disabled: boolean;
  onSelect: () => void;
}) {
   const { t } = useLang();
  return (
    <button
      type="button"
      // Выбранный сканер помечен и цветом, и состоянием: цвет один человек
      // не заметит, а с клавиатуры выбора нет вовсе.
      aria-pressed={selected}
      aria-label={t('dialogs.scan.deviceTitle', { name: device.name, vendor: device.vendor ? `, ${device.vendor}` : '', protocol: protocolLabel(device.backend) })}
      onClick={onSelect}
      disabled={disabled}
      className={clsx(
        'w-full rounded-lg border px-2.5 py-2 text-left transition-colors disabled:opacity-50',
        selected
          ? 'border-success-line bg-success-soft'
          : 'border-line bg-base hover:border-line-mid',
      )}
    >
      <div className="flex items-center gap-1.5">
        <Usb className="h-3.5 w-3.5 shrink-0 text-muted" />
        {/* Метка протокола идёт прямо в строке имени, а не отдельным значком
            сбоку. Причина простая: один и тот же аппарат нередко виден
            дважды — и как устройство WIA, и как источник TWAIN, — и тогда в
            списке оказываются две строки с одинаковым именем. Различать их
            приходится ровно этой меткой, так что она часть имени. */}
        <span
          className={clsx(
            'shrink-0 text-[10px] font-semibold tracking-wide',
            device.backend === 'wia' ? 'text-accent-soft-fg' : 'text-warning-fg',
          )}
        >
          [{protocolLabel(device.backend)}]
        </span>
        <span
          className={clsx(
            'truncate text-xs font-medium',
            selected ? 'text-accent-soft-fg' : 'text-secondary',
          )}
        >
          {device.name}
        </span>
      </div>
      {device.vendor && (
        <div className="mt-1 flex items-center gap-1.5">
          <span className="truncate text-[10px] text-faint">{device.vendor}</span>
        </div>
      )}
    </button>
  );
}

/** Умеет ли устройство такое разрешение. Молчание — не запрет. */
function supportsDpi(caps: ScannerCapabilities, dpi: number): boolean {
  if (caps.resolutions.length > 0) return caps.resolutions.includes(dpi);
  if (caps.resolutionRange) {
    return dpi >= caps.resolutionRange.min && dpi <= caps.resolutionRange.max;
  }
  return true;
}

/** Подбирает разрешение, когда выбранное устройству не подходит. */
function pickDpi(current: number, caps: ScannerCapabilities): number {
  if (supportsDpi(caps, current)) return current;
  if (caps.resolutions.length > 0) {
    return caps.resolutions.reduce((best, value) =>
      Math.abs(value - current) < Math.abs(best - current) ? value : best,
    );
  }
  if (caps.resolutionRange) {
    return Math.min(Math.max(current, caps.resolutionRange.min), caps.resolutionRange.max);
  }
  return current;
}
