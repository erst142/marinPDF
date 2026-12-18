/**
 * Модели и службы ИИ: чем переводить и чем распознавать.
 *
 * Окно во весь экран, а не шторка: слева категории, справа разделы. В полосе
 * шириной 26rem это не помещается — у каждой модели приговор, объём,
 * состояние и действия.
 *
 * ## Три раздела вместо двух вкладок
 *
 * Прежде были вкладки «Локальные» и «Облачные API», а внутри «Локальных» —
 * вперемешку характеристики машины, список моделей, импорт своего файла,
 * проверка обновлений и поиск локальных серверов. Человек приходил за
 * одним — «что переведёт мой документ» — и получал список из двадцати
 * строк, в котором нужное было где-то в середине.
 *
 * Теперь окно отвечает на три вопроса по порядку:
 *
 * 1. **Сейчас переводит** — одна строка наверху: чем именно переводит и
 *    текст уходит в сеть или остаётся здесь. Отсюда же — смена модели.
 * 2. **Модели** — что скачано, что ещё нет, сколько весит и что с этим
 *    делать. Скачанные — первыми: человек чаще смотрит на них.
 * 3. **Службы** — облачные API и локальные серверы в одном списке.
 *
 * ## Категории не смешиваются
 *
 * Перевод и распознавание — разные вопросы, и списки у них разные. Человек,
 * настраивающий переводчик, не должен видеть модели распознавания и гадать,
 * что из этого к чему. Поэтому категория — это боковое меню, а ядро отдаёт
 * список уже отфильтрованным по способности.
 *
 * ## Приговор приходит готовым
 *
 * Цвет «пойдёт / на процессоре / не хватит памяти» считает ядро по свободной
 * памяти и видеокарте. Окно его только показывает: правило в двух местах
 * разошлось бы на первой правке.
 *
 * ## Ключ вводится, но не показывается
 *
 * Ключи облачных служб хранит ядро — в реестре моделей, зашифрованными. Окно
 * отправляет ключ один раз и получает в ответ только признак «ключ задан»:
 * отдавать его обратно значило бы снова разложить секрет открытым текстом,
 * теперь уже в памяти WebView2.
 *
 * ## Обновления своих файлов
 *
 * Проверка — по кнопке, а не при открытии окна: это сетевой запрос, и список
 * моделей не должен зависеть от того, жив ли сейчас чужой сервер. Кнопка
 * «Обновить веса» появляется, только когда на сервере действительно другое.
 *
 * ## Только проверенные модели
 *
 * Список ONNX-моделей — встроенный и расширению не подлежит. Прежде его можно
 * было дополнить своим файлом JSON, но скачанную модель запускает наш код, и
 * модель, на которой этот код не прогоняли, — это обещание, которого мы не
 * можем дать.
 *
 * ## Облачные службы подключаются одним окном
 *
 * Яндекс, DeepL, Google, OpenAI, LibreTranslate и любая служба по шаблону
 * HTTP — всё через «Подключить API» (`ApiConnectDialog`). Там же проверка
 * настоящим запросом до сохранения.
 *
 * ## Фоновых служб без спроса не ставим
 *
 * Модели GGUF исполняет внешний сервер — Ollama или LM Studio. Если он не
 * найден, окно так и говорит и ведёт на страницы загрузки, а не качает и не
 * запускает ничего само.
 */

import clsx from 'clsx';
import {
  CheckCircle2,
  ChevronDown,
  ChevronUp,
  Cpu,
  Crop,
  Download,
  ExternalLink,
  FileText,
  FileUp,
  FolderInput,
  HardDrive,
  Languages,
  MemoryStick,
  Monitor,
  Pencil,
  Plug,
  RefreshCw,
  RotateCw,
  ScanText,
  Server,
  Sparkles,
  FoldHorizontal,
  Trash2,
  X,
} from 'lucide-react';
import { useCallback, useEffect, useRef, useState, type ReactNode } from 'react';

import * as api from '../../api/client';
import type {
  AiCapability,
  AiDiscoveredServer,
  AiEndpointCheck,
  AiFitness,
  AiManagerView,
  AiModelCard,
  LocalEngine,
} from '../../api/types';
import { useSettings } from '../../app/settings';
import { useStore } from '../../app/store';
import type { MessageKey } from '../../lang/areas';
import type { CountForms, Translate } from '../../lang/core';
import { useLang } from '../../lang/react';
import {
  Badge,
  Button,
  Callout,
  EmptyState,
  Field,
  ProgressBar,
  Spinner,
  TextInput,
  Tooltip,
  formatBytes,
  plural,
  useEscape,
  useExit,
  useFocusTrap,
} from '../ui';
import { ApiConnectDialog } from './ApiConnectDialog';
import { LocalAiPicker } from './LocalAiPicker';

/** Ход загрузки: сколько байт и сколько всего. */
type Download = { done: number; total: number };

const CATEGORIES: { id: AiCapability; label: MessageKey; icon: ReactNode }[] = [
  { id: 'translate', label: 'tools.ai.categoryTranslate', icon: <Languages className="h-4 w-4" /> },
  { id: 'ocr', label: 'tools.ai.categoryOcr', icon: <ScanText className="h-4 w-4" /> },
  { id: 'page-detection', label: 'tools.ai.categoryPageDetection', icon: <Crop className="h-4 w-4" /> },
  { id: 'layout', label: 'tools.ai.categoryLayout', icon: <FileText className="h-4 w-4" /> },
  { id: 'dewarp', label: 'tools.ai.categoryDewarp', icon: <FoldHorizontal className="h-4 w-4" /> },
  { id: 'orientation', label: 'tools.ai.categoryOrientation', icon: <RotateCw className="h-4 w-4" /> },
];

/** Что окно обещает человеку в каждой категории. */
const CAPABILITY_NOTE: Record<AiCapability, MessageKey> = {
  translate: 'tools.ai.noteTranslate',
  ocr: 'tools.ai.noteOcr',
  'page-detection': 'tools.ai.notePageDetection',
  layout: 'tools.ai.noteLayout',
  dewarp: 'tools.ai.noteDewarp',
  orientation: 'tools.ai.noteOrientation',
};

/** Приговор о совместимости — цвет и короткая подпись. */
const FITNESS: Record<AiFitness, { tone: string; label: MessageKey }> = {
  recommended: { tone: 'bg-success', label: 'tools.ai.fitnessRecommended' },
  'cpu-only': { tone: 'bg-warning', label: 'tools.ai.fitnessCpuOnly' },
  'not-recommended': { tone: 'bg-danger', label: 'tools.ai.fitnessNotRecommended' },
  unavailable: { tone: 'bg-raised', label: 'tools.ai.fitnessUnavailable' },
};

/** Формы слова «ядро» — из словаря, а не из кода. */
function coreForms(t: Translate): CountForms {
  return {
    ru: [t('tools.ai.core.one'), t('tools.ai.core.few'), t('tools.ai.core.many')],
    en: [t('tools.ai.core.one'), t('tools.ai.core.many')],
  };
}

/** Формы слова «поток». */
function threadForms(t: Translate): CountForms {
  return {
    ru: [t('tools.ai.thread.one'), t('tools.ai.thread.few'), t('tools.ai.thread.many')],
    en: [t('tools.ai.thread.one'), t('tools.ai.thread.many')],
  };
}

const OLLAMA_URL = 'https://ollama.com/download';
const LM_STUDIO_URL = 'https://lmstudio.ai';

function message(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

// ---------------------------------------------------------------------------
// Окно
// ---------------------------------------------------------------------------

export function AiManager({ onClose }: { onClose: () => void }) {
  const { t } = useLang();
  const { notify } = useStore();
  const settings = useSettings();
  // Родитель убирает окно сам, поэтому закрытие отложено: сначала гаснет
  // карточка, и только потом окно исчезает.
  const { closing, requestExit } = useExit();
  const close = useCallback(() => requestExit(onClose), [requestExit, onClose]);
  // Окно держит фокус внутри себя и закрывается по Escape — как любое другое.
  const card = useRef<HTMLDivElement>(null);
  useFocusTrap(card);
  useEscape(close);

  const [capability, setCapability] = useState<AiCapability>('translate');
  const [view, setView] = useState<AiManagerView | null>(null);
  const [failed, setFailed] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [downloads, setDownloads] = useState<Record<string, Download>>({});
  const [picker, setPicker] = useState(false);
  /** `undefined` — окно закрыто, `null` — новая служба, строка — правка. */
  const [apiDialog, setApiDialog] = useState<string | null | undefined>(undefined);
  const [engines, setEngines] = useState<LocalEngine[] | null>(null);
  const [machine, setMachine] = useState(false);
  // Заголовок раздела — та же строка, что и в боковом меню.
  const category = CATEGORIES.find((item) => item.id === capability);

  const fail = useCallback(
    (title: string, error: unknown) => notify({ kind: 'error', title, detail: message(error) }),
    [notify],
  );

  // Окно перечитывается целиком на каждую смену категории: приговор зависит
  // от свободной памяти, а она меняется сама по себе.
  useEffect(() => {
    let cancelled = false;
    setView(null);
    setFailed(null);
    api
      .aiManagerView(capability)
      .then((next) => {
        if (!cancelled) setView(next);
      })
      .catch((error) => {
        if (!cancelled) setFailed(message(error));
      });
    return () => {
      cancelled = true;
    };
  }, [capability]);

  // Модели для направления: из них видно, что переведёт на самом деле.
  const source = settings.translation.source ?? 'auto';
  const target = settings.translation.target ?? 'ru';
  useEffect(() => {
    let cancelled = false;
    api
      .translateLocalEngines(source, target)
      .then((list) => {
        if (!cancelled) setEngines(list);
      })
      .catch(() => {
        if (!cancelled) setEngines(null);
      });
    return () => {
      cancelled = true;
    };
  }, [source, target]);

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

  /** Любая правка возвращает свежее окно — держим его, а не латаем старое. */
  const act = async (id: string, title: string, task: () => Promise<AiManagerView>) => {
    setBusy(id);
    try {
      setView(await task());
    } catch (error) {
      fail(title, error);
    } finally {
      setBusy(null);
      setDownloads((current) => {
        const next = { ...current };
        delete next[id];
        return next;
      });
    }
  };

  const install = (card: AiModelCard) =>
    act(card.id, t('tools.model.downloadFailed', { title: card.title }), () =>
      api.aiInstallModel(card.id, capability),
    );

  const forget = (card: AiModelCard) => {
    if (settings.translation.endpointId === card.id) {
      settings.setTranslation({ provider: 'local', endpointId: null });
    }
    return act(card.id, t('tools.ai.forgetFailed', { title: card.title }), () =>
      api.aiForgetModel(card.id, capability),
    );
  };

  const importFile = async (updateUrl: string) => {
    const [path] = await api.pickFiles([{ nameKey: 'file.gguf', extensions: ['gguf'] }], false);
    if (!path) return;
    await act('import', t('tools.ai.importFailed'), () =>
      api.aiImportModelFile(path, updateUrl.trim() || null, capability),
    );
  };

  const checkUpdates = () =>
    act('updates', t('tools.ai.checkUpdatesFailed'), () => api.aiCheckUpdates(capability));

  const updateModel = (card: AiModelCard) =>
    act(card.id, t('tools.ai.updateFailed', { title: card.title }), () =>
      api.aiUpdateModel(card.id, capability),
    );

  const chooseFolder = async (reset: boolean) => {
    const path = reset ? null : await api.pickDirectory(t('tools.ai.modelsDirDialog'));
    if (!reset && !path) return;
    setBusy('storage');
    try {
      const change = await api.aiSetModelsDir(path, capability);
      setView(change.view);
      const { moved, leftBehind } = change.relocation;
      notify({
        kind: leftBehind.length > 0 ? 'info' : 'success',
        title: t('tools.ai.modelsDirChanged'),
        detail:
          leftBehind.length > 0
            ? t('tools.ai.modelsMoved', { moved, left: leftBehind.join('; ') })
            : moved > 0
              ? t('tools.ai.modelsMovedCount', { count: moved })
              : t('tools.ai.nothingToMove'),
      });
    } catch (error) {
      fail(t('tools.ai.modelsDirFailed'), error);
    } finally {
      setBusy(null);
    }
  };

  return (
    <div
      className={clsx(
        'fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-6',
        closing && 'mp-anim-backdrop-out',
      )}
    >
      <div
        ref={card}
        role="dialog"
        aria-modal="true"
        aria-label={t('tools.ai.windowTitle')}
        tabIndex={-1}
        className={clsx(
          'flex h-full max-h-[min(92vh,860px)] w-full max-w-[min(96vw,1080px)] overflow-hidden rounded-2xl border border-line-mid bg-sunken shadow-2xl',
          closing ? 'mp-anim-dialog-out' : 'mp-anim-dialog',
        )}
      >
        {/* Категории: списки перевода и распознавания не смешиваются. */}
        <aside className="flex w-56 shrink-0 flex-col border-r border-line bg-base/40">
          <header className="flex items-center gap-2.5 border-b border-line px-4 py-3">
            <span className="flex h-7 w-7 shrink-0 items-center justify-center rounded-lg bg-accent-soft text-accent-soft-fg">
              <Sparkles className="h-5 w-5" />
            </span>
            <h2 className="text-sm font-semibold text-primary">{t('tools.ai.windowTitle')}</h2>
          </header>
          <nav className="flex flex-col gap-1 p-2">
            {CATEGORIES.map((category) => (
              <button
                key={category.id}
                type="button"
                onClick={() => setCapability(category.id)}
                className={clsx(
                  'flex items-center gap-2 rounded-lg px-3 py-2 text-left text-xs font-medium transition-colors',
                  capability === category.id
                    ? 'bg-accent-soft text-accent-soft-fg'
                    : 'text-secondary hover:bg-panel hover:text-primary',
                )}
              >
                {category.icon}
                {t(category.label)}
              </button>
            ))}
          </nav>
        </aside>

        <section className="flex min-w-0 flex-1 flex-col">
          <header className="flex shrink-0 items-start justify-between gap-4 border-b border-line px-5 py-3">
            <div className="min-w-0">
              <h3 className="text-sm font-semibold text-primary">
                {category ? t(category.label) : ''}
              </h3>
              <p className="mt-0.5 text-[11px] leading-snug text-muted">
                {t(CAPABILITY_NOTE[capability])}
              </p>
            </div>
            <IconButton title={t('common.close')} onClick={close}>
              <X className="h-4 w-4" />
            </IconButton>
          </header>

          <div className="min-h-0 flex-1 space-y-5 overflow-y-auto px-5 py-4">
            {failed && (
              <Callout kind="danger" title={t('tools.ai.listFailed')}>
                {failed}
              </Callout>
            )}
            {!view && !failed && (
              <div className="flex items-center gap-2 text-xs text-muted">
                <Spinner /> {t('tools.ai.loading')}
              </div>
            )}

            {view && (
              <>
                <MachineStrip
                  view={view}
                  open={machine}
                  onToggle={() => setMachine((value) => !value)}
                />

                {capability === 'translate' && (
                  <NowSection
                    view={view}
                    engines={engines}
                    onChoose={() => setPicker(true)}
                    onEditService={() => setApiDialog(settings.translation.endpointId ?? null)}
                  />
                )}

                <ModelsSection
                  view={view}
                  capability={capability}
                  busy={busy}
                  downloads={downloads}
                  onInstall={(card) => void install(card)}
                  onForget={(card) => void forget(card)}
                  onImport={(updateUrl) => void importFile(updateUrl)}
                  onCheckUpdates={() => void checkUpdates()}
                  onUpdate={(card) => void updateModel(card)}
                  onChooseFolder={(reset) => void chooseFolder(reset)}
                />

                <ServicesSection
                  view={view}
                  capability={capability}
                  busy={busy}
                  onForget={(card) => void forget(card)}
                  onView={setView}
                  onConnect={() => setApiDialog(null)}
                  onEdit={(id) => setApiDialog(id)}
                  onFail={fail}
                />
              </>
            )}
          </div>
        </section>
      </div>

      {picker && <LocalAiPicker onClose={() => setPicker(false)} />}
      {apiDialog !== undefined && (
        <ApiConnectDialog
          capability={capability}
          editId={apiDialog}
          onClose={() => setApiDialog(undefined)}
          onSaved={(next, id) => {
            setView(next);
            // Только что подключённую службу сразу и выбираем: подключают её,
            // чтобы пользоваться, и второй щелчок по «Использовать» был бы
            // ритуалом.
            if (id && apiDialog === null) {
              settings.setTranslation({ provider: 'custom', endpointId: id });
            }
            setApiDialog(undefined);
          }}
        />
      )}
    </div>
  );
}

// ---------------------------------------------------------------------------
// Характеристики машины
// ---------------------------------------------------------------------------

/**
 * Приговор о машине — одной строкой, а не карточкой.
 *
 * Полная карточка занимала пол-окна, а нужна была по одному разу: понять,
 * потянет ли модель. Остальное — по кнопке.
 */
function MachineStrip({
  view,
  open,
  onToggle,
}: {
  view: AiManagerView;
  open: boolean;
  onToggle: () => void;
}) {
  const { t } = useLang();
  const { machine } = view;
  return (
    <div className="rounded-xl border border-line bg-base">
      <button
        type="button"
        onClick={onToggle}
        className="flex w-full items-center gap-3 px-3 py-2 text-left"
      >
        <Monitor className="h-4 w-4 shrink-0 text-muted" />
        <span className="min-w-0 flex-1 text-[11px] text-secondary">
          <span className="text-primary">{machine.cpuBrand}</span>
          {' · '}
          {t('tools.ai.ramFree', {
            free: formatBytes(machine.availableRam),
            total: formatBytes(machine.totalRam),
          })}
          {machine.gpus.length > 0
            ? machine.gpus.map((gpu) => gpu.name).join(', ')
            : t('tools.ai.noGpu')}
        </span>
        {open ? (
          <ChevronUp className="h-3.5 w-3.5 shrink-0 text-muted" />
        ) : (
          <ChevronDown className="h-3.5 w-3.5 shrink-0 text-muted" />
        )}
      </button>
      {open && <MachineCard view={view} />}
    </div>
  );
}

function MachineCard({ view }: { view: AiManagerView }) {
  const { t } = useLang();
  const { machine } = view;
  const discrete = machine.gpus.filter((gpu) => !gpu.integrated);
  const integrated = machine.gpus.filter((gpu) => gpu.integrated);

  return (
    <div className="border-t border-line px-3 pb-3 pt-2">
      <div className="grid gap-2 text-[11px] text-secondary sm:grid-cols-3">
        <Spec icon={<Cpu className="h-3.5 w-3.5" />} title={t('tools.ai.cpu')}>
          <span className="text-primary">{machine.cpuBrand}</span>
          <span>
            {plural(machine.physicalCores, coreForms(t))} · {plural(machine.logicalCores, threadForms(t))}
            {machine.avx2 ? ' · AVX2' : t('tools.ai.noAvx2')}
          </span>
        </Spec>
        <Spec icon={<MemoryStick className="h-3.5 w-3.5" />} title={t('tools.ai.ram')}>
          <span className="text-primary">
            {t('tools.ai.ramFreeDetail', {
              free: formatBytes(machine.availableRam),
              total: formatBytes(machine.totalRam),
            })}
          </span>
        </Spec>
        <Spec icon={<Monitor className="h-3.5 w-3.5" />} title={t('tools.ai.gpu')}>
          {discrete.map((gpu) => (
            <span key={gpu.name} className="text-primary">
              {t('tools.ai.gpuMemory', {
                name: gpu.name,
                free: formatBytes(gpu.availableVram),
                total: formatBytes(gpu.dedicatedVram),
              })}
            </span>
          ))}
          {discrete.length === 0 && integrated.length > 0 && (
            <span>{t('tools.ai.integratedGpu', { name: integrated[0].name })}</span>
          )}
          {machine.gpus.length === 0 && <span>{t('tools.ai.gpuNotFound')}</span>}
        </Spec>
      </div>
    </div>
  );
}

function Spec({ icon, title, children }: { icon: ReactNode; title: string; children: ReactNode }) {
  return (
    <div className="space-y-0.5">
      <p className="flex items-center gap-1.5 text-[10px] uppercase tracking-wider text-faint">
        {icon}
        {title}
      </p>
      <div className="flex flex-col gap-0.5">{children}</div>
    </div>
  );
}

// ---------------------------------------------------------------------------
// Сейчас переводит
// ---------------------------------------------------------------------------

/**
 * Ответ на первый вопрос окна: чем переводит и куда уходит текст.
 *
 * Раньше этого ответа не было нигде: список моделей начинался со слова
 * «Модели», и человеку приходилось самому догадываться, что перевод
 * пойдёт локально и какой именно моделью.
 */
function NowSection({
  view,
  engines,
  onChoose,
  onEditService,
}: {
  view: AiManagerView;
  engines: LocalEngine[] | null;
  onChoose: () => void;
  onEditService: () => void;
}) {
  const { t } = useLang();
  const settings = useSettings();
  const provider = settings.translation.provider ?? 'local';
  const endpointId = provider === 'custom' ? settings.translation.endpointId : null;
  const chosen = settings.translation.model ?? 'auto';
  const engine = engines?.find((item) => item.id === chosen) ?? engines?.[0] ?? null;
  const cloud = view.models.find((card) => card.id === endpointId);

  return (
    <section>
      <SectionTitle>{t('tools.ai.nowTranslates')}</SectionTitle>
      <div className="flex flex-wrap items-center gap-3 rounded-xl border border-accent-line bg-accent-soft/30 px-4 py-3">
        <div className="min-w-0 flex-1">
          {provider === 'local' ? (
            <>
              <p className="text-sm font-semibold text-primary">
                {engine ? (engine.id === 'auto' ? engine.model || t('tools.model.auto') : engine.title) : '—'}
              </p>
              <p className="mt-0.5 text-[11px] text-muted">
                {engine
                  ? t('tools.provider.textStaysLocal')
                  : t('tools.ai.localModelHint')}
              </p>
            </>
          ) : (
            <>
              <p className="text-sm font-semibold text-primary">
                {cloud?.title ??
                  (endpointId ? t('tools.provider.serviceNotFound') : t('tools.provider.cloudService'))}
              </p>
              <p className="mt-0.5 text-[11px] text-muted">
                {t('tools.provider.textGoesToService')}
              </p>
            </>
          )}
        </div>
        {provider === 'local' ? (
          <Button variant="primary" icon={<Languages className="h-3.5 w-3.5" />} onClick={onChoose}>
            {t('tools.ai.changeModel')}
          </Button>
        ) : (
          <div className="flex items-center gap-2">
            <SmallButton onClick={() => settings.setTranslation({ provider: 'local' })}>
              {t('tools.ai.translateLocally')}
            </SmallButton>
            <Button variant="primary" icon={<Plug className="h-3.5 w-3.5" />} onClick={onEditService}>
              {t('tools.ai.changeService')}
            </Button>
          </div>
        )}
      </div>
      {view.machine.power.onBattery && (
        <Callout kind="warning" title={t('tools.ai.onBatteryTitle')}>
          {t('tools.ai.onBatteryBody')}
          {view.machine.power.batteryPercent !== null
            ? t('tools.ai.batteryNow', { percent: view.machine.power.batteryPercent })
            : ''}
          {t('tools.ai.onBatteryAdvice')}
        </Callout>
      )}
    </section>
  );
}

// ---------------------------------------------------------------------------
// Модели
// ---------------------------------------------------------------------------

function SectionTitle({ children }: { children: ReactNode }) {
  return (
    <h4 className="mb-2 text-[11px] font-semibold uppercase tracking-wider text-muted">
      {children}
    </h4>
  );
}

/** Заголовок раздела с пометкой справа — одной строкой, а не двумя. */
function SectionHead({
  title,
  note,
  action,
}: {
  title: string;
  note?: ReactNode;
  action?: ReactNode;
}) {
  return (
    <div className="mb-2 flex items-center justify-between gap-3">
      <div className="flex min-w-0 items-baseline gap-3">
        <h4 className="shrink-0 text-[11px] font-semibold uppercase tracking-wider text-muted">
          {title}
        </h4>
        {note && <span className="truncate text-[11px] text-faint">{note}</span>}
      </div>
      {action}
    </div>
  );
}

function ModelsSection({
  view,
  capability,
  busy,
  downloads,
  onInstall,
  onForget,
  onImport,
  onCheckUpdates,
  onUpdate,
  onChooseFolder,
}: {
  view: AiManagerView;
  capability: AiCapability;
  busy: string | null;
  downloads: Record<string, Download>;
  onInstall: (card: AiModelCard) => void;
  onForget: (card: AiModelCard) => void;
  onImport: (updateUrl: string) => void;
  onCheckUpdates: () => void;
  onUpdate: (card: AiModelCard) => void;
  onChooseFolder: (reset: boolean) => void;
}) {
  const { t } = useLang();
  const settings = useSettings();
  const [updateUrl, setUpdateUrl] = useState('');
  const own = view.models.filter(
    (card) => card.origin === 'catalog' || card.origin === 'system' || card.origin === 'user-file',
  );
  // Скачанные — первыми: человек чаще смотрит на них, чем на список
  // ещё не скачанного.
  const ready = own.filter((card) => card.state.kind === 'ready');
  const rest = own.filter((card) => card.state.kind !== 'ready');
  const chosen = settings.translation.model ?? null;

  return (
    <section>
      <SectionHead
        title={t('tools.ai.modelsTitle')}
        note={t('tools.ai.modelsOnDisk', { ready: ready.length, total: own.length })}
      />

      <div className="space-y-2">
        {[...ready, ...rest].map((card) => (
          <ModelRow
            key={card.id}
            card={card}
            capability={capability}
            busy={busy === card.id}
            busyId={busy}
            download={downloads[card.id]}
            chosen={chosen === card.id}
            onInstall={() => onInstall(card)}
            onForget={() => onForget(card)}
            onUpdate={() => onUpdate(card)}
          />
        ))}
      </div>

      {capability === 'translate' && (
        <>
          <div className="mt-3 space-y-2 rounded-xl border border-dashed border-line-mid px-3 py-2">
            <div className="flex items-center justify-between gap-3">
              <p className="text-[11px] leading-snug text-muted">
                {t('tools.ai.ownFileBefore')} <span className="font-mono">.gguf</span>
                {t('tools.ai.ownFileAfter')}
              </p>
              <SmallButton
                icon={<FileUp className="h-3.5 w-3.5" />}
                loading={busy === 'import'}
                disabled={busy !== null}
                onClick={() => onImport(updateUrl)}
              >
                {t('tools.ai.importOwnFile')}
              </SmallButton>
            </div>
            <Field
              label={t('tools.ai.updateSourceLabel')}
              hint={t('tools.ai.updateSourceHint')}
            >
              <TextInput
                value={updateUrl}
                onChange={setUpdateUrl}
                placeholder="https://example.com/models/model-q4.gguf"
                monospace
              />
            </Field>
          </div>

          {view.models.some((card) => card.update) && (
            <div className="mt-3 flex items-center justify-between gap-3 px-1">
              <p className="text-[11px] text-muted">{t('tools.ai.updateSourceNote')}</p>
              <SmallButton
                icon={<RefreshCw className="h-3.5 w-3.5" />}
                loading={busy === 'updates'}
                disabled={busy !== null}
                onClick={onCheckUpdates}
              >
                {t('tools.ai.checkUpdates')}
              </SmallButton>
            </div>
          )}
        </>
      )}

      {capability === 'ocr' && (
        <p className="mt-3 text-[11px] leading-snug text-faint">{t('tools.ai.ocrNote')}</p>
      )}

      {capability === 'page-detection' && (
        <p className="mt-3 text-[11px] leading-snug text-faint">{t('tools.ai.pageDetectionNote')}</p>
      )}

      {capability === 'layout' && (
        <p className="mt-3 text-[11px] leading-snug text-faint">{t('tools.ai.layoutNote')}</p>
      )}

      <StorageLine view={view} busy={busy === 'storage'} onChoose={onChooseFolder} />
    </section>
  );
}

/** Где лежат модели — одной строкой под списком. */
function StorageLine({
  view,
  busy,
  onChoose,
}: {
  view: AiManagerView;
  busy: boolean;
  onChoose: (reset: boolean) => void;
}) {
  const { t } = useLang();
  return (
    <div className="mt-3 flex flex-wrap items-center gap-2 rounded-xl border border-dashed border-line-mid px-3 py-2">
      <HardDrive className="h-3.5 w-3.5 shrink-0 text-muted" />
      <span className="text-[11px] text-muted">{t('tools.ai.modelsFolder')}</span>
      <span
        className="min-w-0 flex-1 truncate font-mono text-[10px] text-secondary"
        title={view.modelsDir}
      >
        {view.modelsDir}
      </span>
      <span className="text-[11px] text-faint">
        {t('tools.ai.freeSpace', { size: formatBytes(view.machine.modelsFreeSpace) })}
      </span>
      <SmallButton
        icon={<FolderInput className="h-3.5 w-3.5" />}
        loading={busy}
        onClick={() => onChoose(false)}
      >
        {t('common.edit')}
      </SmallButton>
      {!view.modelsDirIsDefault && (
        <SmallButton onClick={() => onChoose(true)}>{t('common.default')}</SmallButton>
      )}
    </div>
  );
}

/** Приговор о совместимости — цвет и короткая подпись. */
function FitnessBadge({ card }: { card: AiModelCard }) {
  const { t } = useLang();
  const fitness = FITNESS[card.verdict.fitness];
  return (
    <span
      className="inline-flex items-center gap-1.5 text-[10px] text-secondary"
      title={card.verdict.reason}
    >
      <span className={clsx('h-2 w-2 rounded-full', fitness.tone)} />
      {t(fitness.label)}
    </span>
  );
}

function ModelRow({
  card,
  capability,
  busy,
  busyId,
  download,
  chosen,
  onInstall,
  onForget,
  onUpdate,
}: {
  card: AiModelCard;
  capability: AiCapability;
  /** Эта строка занята прямо сейчас. */
  busy: boolean;
  /** Что занято вообще: пока что-то занято, остальные строки не трогают. */
  busyId: string | null;
  download?: Download;
  chosen: boolean;
  onInstall: () => void;
  onForget: () => void;
  onUpdate: () => void;
}) {
  const { t, locale } = useLang();
  const settings = useSettings();
  const state = card.state;
  const ready = state.kind === 'ready';
  // Локальная модель — это и провайдер «локально»: одной смены модели мало,
  // пока документ уходит в облачную службу.
  const use = () => settings.setTranslation({ provider: 'local', model: card.id });

  return (
    <div className="rounded-xl border border-line bg-base p-3">
      <div className="flex items-start gap-3">
        <span
          className={clsx(
            'mt-1.5 h-2 w-2 shrink-0 rounded-full',
            ready ? 'bg-success' : download ? 'bg-accent' : 'bg-line-strong',
          )}
        />
        <div className="min-w-0 flex-1 space-y-1">
          <p className="flex flex-wrap items-center gap-2 text-xs font-medium text-primary">
            {card.title}
            {card.isRecommended && <Badge tone="blue">{t('tools.ai.recommendedBadge')}</Badge>}
            {ready && <Badge tone="green">{t('tools.model.ready')}</Badge>}
            {state.kind === 'broken' && <Badge tone="amber">{t('tools.ai.incompleteBadge')}</Badge>}
            {chosen && <Badge tone="blue">{t('tools.model.inUse')}</Badge>}
            {card.update?.available && <Badge tone="blue">{t('tools.ai.updateAvailableBadge')}</Badge>}
          </p>
          <div className="flex flex-wrap items-center gap-3">
            <FitnessBadge card={card} />
            {card.sizeBytes > 0 && (
              <span className="text-[10px] text-faint">{formatBytes(card.sizeBytes)}</span>
            )}
          </div>
          {(state.kind === 'broken' || state.kind === 'unreachable') && (
            <p className="text-[10px] leading-snug text-warning-fg">{state.reason}</p>
          )}
          {card.installBlocked && !ready && (
            <p className="text-[10px] leading-snug text-danger-fg">{card.installBlocked}</p>
          )}
          {card.update && (
            <p
              className={clsx(
                'text-[10px] leading-snug',
                card.update.available ? 'text-accent-soft-fg' : 'text-faint',
              )}
              title={card.update.source}
            >
              {card.update.note ?? t('tools.ai.neverChecked')}
              {card.update.checkedAt !== null &&
                ` · ${new Date(card.update.checkedAt * 1000).toLocaleString(locale)}`}
            </p>
          )}
          {download && (
            <div className="pt-1">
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
            </div>
          )}
        </div>
        <div className="flex shrink-0 items-center gap-1">
          {busy && !download && <Spinner />}
          {capability === 'translate' && ready && !chosen && (
            <SmallButton onClick={use}>{t('tools.model.use')}</SmallButton>
          )}
          {card.origin === 'catalog' && !ready && (
            <SmallButton
              icon={<Download className="h-3.5 w-3.5" />}
              disabled={busyId !== null || card.installBlocked !== null}
              title={card.installBlocked ?? undefined}
              onClick={onInstall}
            >
              {state.kind === 'broken' ? t('tools.ai.finishDownload') : t('common.download')}
            </SmallButton>
          )}
          {card.update?.available && (
            <SmallButton
              icon={<RefreshCw className="h-3.5 w-3.5" />}
              disabled={busyId !== null}
              loading={busyId === card.id}
              onClick={onUpdate}
            >
              {t('tools.ai.updateWeights')}
            </SmallButton>
          )}
          {card.removable && (
            <IconButton
              title={
                card.origin === 'user-file'
                  ? t('tools.ai.removeKeepFile')
                  : t('tools.ai.removeDelete')
              }
              danger
              disabled={busyId !== null}
              onClick={onForget}
            >
              <Trash2 className="h-3.5 w-3.5" />
            </IconButton>
          )}
        </div>
      </div>
    </div>
  );
}

// ---------------------------------------------------------------------------
// Службы
// ---------------------------------------------------------------------------

function ServicesSection({
  view,
  capability,
  busy,
  onForget,
  onView,
  onConnect,
  onEdit,
  onFail,
}: {
  view: AiManagerView;
  capability: AiCapability;
  busy: string | null;
  onForget: (card: AiModelCard) => void;
  onView: (view: AiManagerView) => void;
  onConnect: () => void;
  onEdit: (id: string) => void;
  onFail: (title: string, error: unknown) => void;
}) {
  const { t } = useLang();
  const cloud = view.models.filter(
    (card) => card.origin === 'user-endpoint' && card.runtime === 'cloud',
  );

  if (capability !== 'translate') {
    return (
      <section>
        <SectionTitle>{t('tools.ai.services')}</SectionTitle>
        <EmptyState
          icon={<Plug className="h-6 w-6" />}
          title={t('tools.ai.noCloudNeeded')}
          description={
            capability === 'ocr'
              ? t('tools.ai.ocrLocal')
              : capability === 'layout'
                ? t('tools.ai.layoutLocal')
                : t('tools.ai.pageDetectionLocal')
          }
        />
      </section>
    );
  }

  return (
    <section>
      <SectionHead
        title={t('tools.ai.services')}
        note={t('tools.ai.servicesNote')}
        action={
          <Button variant="primary" icon={<Plug className="h-3.5 w-3.5" />} onClick={onConnect}>
            {t('tools.ai.connectApi')}
          </Button>
        }
      />

      <div className="space-y-2">
        {cloud.map((card) => (
          <EndpointRow
            key={card.id}
            card={card}
            busy={busy === card.id}
            onForget={onForget}
            onEdit={() => onEdit(card.id)}
          />
        ))}
        {cloud.length === 0 && (
          <div className="rounded-xl border border-line bg-base p-3">
            <p className="text-xs font-medium text-primary">{t('tools.ai.noCloudConnected')}</p>
            <p className="mt-0.5 text-[11px] text-muted">{t('tools.ai.cloudHint')}</p>
          </div>
        )}
      </div>

      <Callout kind="warning" title={t('tools.ai.textGoesToChosenService')}>
        {t('tools.ai.cloudWarningBody')}
      </Callout>

      <LocalServers
        view={view}
        capability={capability}
        busy={busy}
        onView={onView}
        onFail={onFail}
        onForget={onForget}
      />
    </section>
  );
}

// ---------------------------------------------------------------------------
// Локальные серверы
// ---------------------------------------------------------------------------

function LocalServers({
  view,
  capability,
  busy,
  onView,
  onFail,
  onForget,
}: {
  view: AiManagerView;
  capability: AiCapability;
  busy: string | null;
  onView: (view: AiManagerView) => void;
  onFail: (title: string, error: unknown) => void;
  onForget: (card: AiModelCard) => void;
}) {
  const { t } = useLang();
  const [servers, setServers] = useState<AiDiscoveredServer[] | null>(null);
  const [probing, setProbing] = useState(false);
  const [connecting, setConnecting] = useState<string | null>(null);

  const probe = useCallback(async () => {
    setProbing(true);
    try {
      setServers(await api.aiProbeLocalServers());
    } catch {
      setServers([]);
    } finally {
      setProbing(false);
    }
  }, []);

  useEffect(() => {
    void probe();
  }, [probe]);

  const connected = view.models.filter(
    (card) => card.origin === 'user-endpoint' && card.runtime === 'open-ai-compatible',
  );
  const isConnected = (baseUrl: string, model: string) =>
    connected.some((card) => card.note === `${baseUrl} · ${model}`);

  const connect = async (server: AiDiscoveredServer, model: string) => {
    const key = `${server.baseUrl}|${model}`;
    setConnecting(key);
    try {
      onView(
        await api.aiSaveEndpoint(
          {
            title: `${server.title} · ${model}`,
            baseUrl: server.baseUrl,
            model,
            dialect: 'open-ai-chat',
            capability,
          },
          capability,
        ),
      );
    } catch (error) {
      onFail(t('tools.ai.connectFailed'), error);
    } finally {
      setConnecting(null);
    }
  };

  return (
    <div className="mt-4 space-y-2">
      <div className="flex items-center justify-between">
        <p className="flex items-center gap-1.5 text-xs font-medium text-primary">
          <Server className="h-3.5 w-3.5" />
          {t('tools.ai.localServers')}
        </p>
        <button
          type="button"
          onClick={() => void probe()}
          disabled={probing}
          className="inline-flex items-center gap-1 text-[11px] text-muted transition-colors hover:text-primary disabled:opacity-40"
        >
          <RefreshCw className={clsx('h-3.5 w-3.5', probing && 'mp-spin')} />
          {t('tools.ai.rescan')}
        </button>
      </div>

      {connected.map((card) => (
        <EndpointRow key={card.id} card={card} busy={busy === card.id} onForget={onForget} />
      ))}

      {servers === null && probing && (
        <div className="flex items-center gap-2 text-[11px] text-muted">
          <Spinner /> {t('tools.ai.searchingServers')}
        </div>
      )}

      {servers !== null && servers.length === 0 && connected.length === 0 && (
        <div className="rounded-xl border border-line bg-base p-4">
          <p className="mb-1 text-xs font-semibold text-primary">{t('tools.ai.localServerRequired')}</p>
          <p className="mb-3 text-[11px] leading-relaxed text-muted">
            {t('tools.ai.localServerBody')}
          </p>
          <div className="flex flex-wrap gap-2">
            <ExternalButton href={OLLAMA_URL}>{t('tools.ai.downloadOllama')}</ExternalButton>
            <ExternalButton href={LM_STUDIO_URL}>{t('tools.ai.downloadLmStudio')}</ExternalButton>
            <SmallButton
              icon={<RefreshCw className="h-3.5 w-3.5" />}
              loading={probing}
              onClick={() => void probe()}
            >
              {t('tools.ai.rescan')}
            </SmallButton>
          </div>
        </div>
      )}

      {servers?.map((server) => (
        <div key={server.baseUrl} className="rounded-xl border border-line bg-base p-3">
          <p className="text-xs font-medium text-primary">
            {server.title}{' '}
            <span className="font-mono text-[10px] font-normal text-faint">{server.baseUrl}</span>
          </p>
          {server.models.length === 0 ? (
            <p className="mt-1 text-[11px] text-muted">{t('tools.ai.serverNoModels')}</p>
          ) : (
            <div className="mt-2 flex flex-wrap gap-1.5">
              {server.models.map((model) => {
                const done = isConnected(server.baseUrl, model);
                const key = `${server.baseUrl}|${model}`;
                return (
                  <button
                    key={model}
                    type="button"
                    disabled={done || connecting !== null}
                    onClick={() => void connect(server, model)}
                    className={clsx(
                      'inline-flex items-center gap-1 rounded-md border px-2 py-1 text-[11px] transition-colors disabled:cursor-default',
                      done
                        ? 'border-success-line text-success-fg'
                        : 'border-line-mid text-secondary hover:border-accent-strong hover:text-accent-soft-fg',
                    )}
                  >
                    {connecting === key ? (
                      <Spinner />
                    ) : done ? (
                      <CheckCircle2 className="h-3.5 w-3.5" />
                    ) : (
                      <Plug className="h-3.5 w-3.5" />
                    )}
                    {model}
                  </button>
                );
              })}
            </div>
          )}
        </div>
      ))}
    </div>
  );
}

function ExternalButton({ href, children }: { href: string; children: ReactNode }) {
  return (
    <a
      href={href}
      target="_blank"
      rel="noreferrer"
      className="inline-flex items-center gap-1 rounded-lg border border-line-mid px-2.5 py-1 text-[11px] font-medium text-secondary transition-colors hover:border-accent-strong hover:text-accent-soft-fg"
    >
      {children}
      <ExternalLink className="h-3.5 w-3.5" />
    </a>
  );
}

// ---------------------------------------------------------------------------
// Служба: своя или найденная
// ---------------------------------------------------------------------------

function EndpointRow({
  card,
  busy,
  onForget,
  onEdit,
}: {
  card: AiModelCard;
  busy: boolean;
  onForget: (card: AiModelCard) => void;
  onEdit?: () => void;
}) {
  const { t } = useLang();
  const settings = useSettings();
  const [check, setCheck] = useState<AiEndpointCheck | null>(null);
  const [testing, setTesting] = useState(false);
  // «Использовать» — переводить этой службой.
  const active =
    settings.translation.provider === 'custom' && settings.translation.endpointId === card.id;
  const use = () => settings.setTranslation({ provider: 'custom', endpointId: card.id });

  const test = async () => {
    setTesting(true);
    try {
      setCheck(await api.aiTestEndpoint(card.id));
    } catch (error) {
      setCheck({ ok: false, message: message(error) });
    } finally {
      setTesting(false);
    }
  };

  return (
    <div className="rounded-xl border border-line bg-base p-3">
      <div className="flex items-start gap-3">
        <span
          className={clsx(
            'mt-1.5 h-2 w-2 shrink-0 rounded-full',
            active ? 'bg-success' : 'bg-line-strong',
          )}
        />
        <div className="min-w-0 flex-1">
          <p className="flex flex-wrap items-center gap-2 text-xs font-medium text-primary">
            {card.title}
            {active && <Badge tone="green">{t('tools.model.inUse')}</Badge>}
          </p>
          <p className="mt-0.5 text-[11px] leading-snug text-muted">{card.note}</p>
        </div>
        <div className="flex shrink-0 items-center gap-1">
          {active ? (
            <span className="inline-flex items-center gap-1 px-1 text-[11px] text-success-fg">
              <CheckCircle2 className="h-3.5 w-3.5" />
              {t('tools.ai.inUseLabel')}
            </span>
          ) : (
            <SmallButton onClick={use}>{t('tools.model.use')}</SmallButton>
          )}
          <IconButton title={t('tools.ai.testRealRequest')} onClick={() => void test()} disabled={testing}>
            {testing ? <Spinner /> : <RefreshCw className="h-3.5 w-3.5" />}
          </IconButton>
          {onEdit && (
            <IconButton title={t('common.edit')} onClick={onEdit} disabled={busy}>
              <Pencil className="h-3.5 w-3.5" />
            </IconButton>
          )}
          <IconButton title={t('tools.ai.disableService')} danger disabled={busy} onClick={() => onForget(card)}>
            <Trash2 className="h-3.5 w-3.5" />
          </IconButton>
        </div>
      </div>
      {check && (
        // Ответ службы — целиком и с возможностью скопировать: обрезанное
        // «403 Forbid…» ничего не объясняет.
        <p
          className={clsx(
            'mt-2 select-text break-words rounded-lg border px-2.5 py-1.5 text-[11px] leading-snug',
            check.ok
              ? 'border-success-line bg-success-soft text-success-fg'
              : 'border-danger-line bg-danger-soft text-danger-fg',
          )}
        >
          {check.message}
        </p>
      )}
    </div>
  );
}

// ---------------------------------------------------------------------------
// Мелкие кнопки
// ---------------------------------------------------------------------------

/** Кнопка в строке модели — мельче обычной, в стиле строк настроек. */
function SmallButton({
  children,
  onClick,
  icon,
  disabled,
  loading,
  title,
}: {
  children: ReactNode;
  onClick: () => void;
  icon?: ReactNode;
  disabled?: boolean;
  loading?: boolean;
  title?: string;
}) {
  const button = (
    <button
      type="button"
      onClick={onClick}
      disabled={disabled || loading}
      className="inline-flex shrink-0 items-center gap-1.5 rounded-lg border border-line-mid px-2.5 py-1 text-[11px] font-medium text-secondary transition-colors hover:border-accent-strong hover:text-accent-soft-fg disabled:cursor-not-allowed disabled:opacity-40"
    >
      {loading ? <Spinner /> : icon}
      {children}
    </button>
  );

  // Подсказка — общая, как во всём окне.
  if (!title) return button;
  return <Tooltip label={title}>{button}</Tooltip>;
}

function IconButton({
  title,
  onClick,
  disabled,
  danger,
  children,
}: {
  title: string;
  onClick: () => void;
  disabled?: boolean;
  danger?: boolean;
  children: ReactNode;
}) {
  return (
    // Подсказка — общая, как во всём окне: системная появляется позже и
    // выглядит иначе, чем остальные.
    <Tooltip label={title}>
      <button
        type="button"
        aria-label={title}
        onClick={onClick}
        disabled={disabled}
        className={clsx(
          'rounded-lg p-1.5 text-muted transition-colors hover:bg-raised disabled:cursor-not-allowed disabled:opacity-40',
          danger ? 'hover:text-danger-fg' : 'hover:text-primary',
        )}
      >
        {children}
      </button>
    </Tooltip>
  );
}
