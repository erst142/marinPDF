/**
 * Настройки приложения.
 *
 * ## Почему окно, а не шторка
 *
 * Настроек стало много, а шторка справа — 26rem: в ней помещается три поля,
 * и до остальных не добраться. Поэтому настройки живут в своём окне, как
 * окно моделей: слева разделы, справа — то, что в них настраивается.
 *
 * ## Как устроено
 *
 * Разделы отвечают на вопрос «что я хочу настроить», а не «где это
 * применяется в коде». Человек ищет «что-то про печать» — и находит раздел
 * «Печать», а не «Принтер» среди двадцати строк в общем списке. У каждой
 * настройки есть подпись, отвечающая на два вопроса: что она делает и когда
 * её менять.
 *
 * Разделы собраны в четыре группы:
 *
 * * «Интерфейс» — как выглядит окно и как показываются документы;
 * * «Документы» — сохранение, подпись под примечаниями, печать, сканирование;
 * * «Службы и программы» — переводчик и конвертер офисных файлов;
 * * «Система» — что marinPDF добавляет в Windows, что установлено и что
 *   уходит в сеть.
 *
 * Внутри раздела связанные настройки стоят рядом: выбор движка границ — под
 * своим тумблером, свои поля — под набором полей, пороги фильтра — под самим
 * фильтром. То, что нужно редко, свёрнуто.
 *
 * Поиск сверху ищет по разделам: слово «ориентация» находит «Печать», а
 * «границы» — «Сканирование». Поэтому слова-подсказки раздела пишутся теми
 * же словами, что и подписи его настроек: иначе поиск уводит в соседний
 * раздел, где настройки нет.
 *
 * Главная задача экрана — честно показать, что установлено, а что нет. Часть
 * возможностей опирается на чужие программы и на скачиваемые модели, и лучше
 * сообщить об этом заранее, чем выдать ошибку посреди работы.
 *
 * Чем переводить — служба, ключ, модели — живёт в окне «Модели и службы ИИ»:
 * там же, где характеристики машины и приговор о совместимости. Два места для
 * одного выбора разошлись бы на первой правке.
 */

import clsx from 'clsx';
import {
  AppWindow,
  CheckCircle2,
  Cpu,
  ExternalLink,
  Eye,
  FileOutput,
  FolderCog,
  Info,
  Languages,
  MessageSquare,
  Palette,
  Printer,
  RefreshCw,
  ScanLine,
  Search,
  ShieldCheck,
  Sparkles,
  Trash2,
  Type,
  X,
  XCircle,
  type LucideIcon,
} from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';

import * as api from '../../api/client';
import { useSettings } from '../../app/settings';
import type { ViewerSettings } from '../../app/settings';
import { useStore } from '../../app/store';
import { normalizeAccent, useTheme } from '../../app/theme';
import type { MessageKey } from '../../lang/areas';
import type { LanguageSetting } from '../../lang/core';
import { useLang } from '../../lang/react';
import type { MarginPreset } from '../../app/print';
import type {
  AppEnvironment,
  BookCacheInfo,
  LayoutModelStatus,
  OfficeEngineId,
  PrinterInfo,
  TranslationProvider,
  UpdateInfo,
} from '../../api/types';
import {
  Badge,
  Button,
  Callout,
  ColorInput,
  DataRow,
  Field,
  NumberInput,
  Section,
  Segmented,
  Select,
  Spinner,
  Switch,
  TextInput,
  formatBytes,
  pages,
  useEscape,
  useFocusTrap,
} from '../ui';

// ---------------------------------------------------------------------------
// Разделы
// ---------------------------------------------------------------------------

type SectionId =
  | 'appearance'
  | 'language'
  | 'viewer'
  | 'files'
  | 'review'
  | 'print'
  | 'scan'
  | 'translate'
  | 'convert'
  | 'integration'
  | 'about'
  | 'privacy';

interface SectionDef {
  id: SectionId;
  /** Заголовок раздела — ключ надписи. */
  title: MessageKey;
  /** Что внутри — одной строкой: в шапке раздела и в подсказке у пункта. */
  hint: MessageKey;
  /** Группа разделов в списке слева. */
  group: MessageKey;
  icon: LucideIcon;
  /** Слова, по которым раздел находится в поиске. */
  keywords: MessageKey;
}

const SECTIONS: SectionDef[] = [
  {
    id: 'appearance',
    title: 'settings.section.appearance.title',
    hint: 'settings.section.appearance.hint',
    group: 'settings.group.interface',
    icon: Palette,
    keywords: 'settings.section.appearance.keywords',
  },
  {
    id: 'language',
    title: 'settings.section.language.title',
    hint: 'settings.section.language.hint',
    group: 'settings.group.interface',
    icon: Type,
    keywords: 'settings.section.language.keywords',
  },
  {
    id: 'viewer',
    title: 'settings.section.viewer.title',
    hint: 'settings.section.viewer.hint',
    group: 'settings.group.interface',
    icon: Eye,
    keywords: 'settings.section.viewer.keywords',
  },
  {
    id: 'files',
    title: 'settings.section.files.title',
    hint: 'settings.section.files.hint',
    group: 'settings.group.documents',
    icon: FolderCog,
    keywords: 'settings.section.files.keywords',
  },
  {
    id: 'review',
    title: 'settings.section.review.title',
    hint: 'settings.section.review.hint',
    group: 'settings.group.documents',
    icon: MessageSquare,
    keywords: 'settings.section.review.keywords',
  },
  {
    id: 'print',
    title: 'settings.section.print.title',
    hint: 'settings.section.print.hint',
    group: 'settings.group.documents',
    icon: Printer,
    keywords: 'settings.section.print.keywords',
  },
  {
    id: 'scan',
    title: 'settings.section.scan.title',
    hint: 'settings.section.scan.hint',
    group: 'settings.group.documents',
    icon: ScanLine,
    keywords: 'settings.section.scan.keywords',
  },
  {
    id: 'translate',
    title: 'settings.section.translate.title',
    hint: 'settings.section.translate.hint',
    group: 'settings.group.services',
    icon: Languages,
    keywords: 'settings.section.translate.keywords',
  },
  {
    id: 'convert',
    title: 'settings.section.convert.title',
    hint: 'settings.section.convert.hint',
    group: 'settings.group.services',
    icon: FileOutput,
    keywords: 'settings.section.convert.keywords',
  },
  {
    id: 'integration',
    title: 'settings.section.integration.title',
    hint: 'settings.section.integration.hint',
    group: 'settings.group.system',
    icon: AppWindow,
    keywords: 'settings.section.integration.keywords',
  },
  {
    id: 'about',
    title: 'settings.section.about.title',
    hint: 'settings.section.about.hint',
    group: 'settings.group.system',
    icon: Info,
    keywords: 'settings.section.about.keywords',
  },
  {
    id: 'privacy',
    title: 'settings.section.privacy.title',
    hint: 'settings.section.privacy.hint',
    group: 'settings.group.system',
    icon: ShieldCheck,
    keywords: 'settings.section.privacy.keywords',
  },
];

// ---------------------------------------------------------------------------
// Карточка модуля
// ---------------------------------------------------------------------------

function ModuleCard({
  found,
  name,
  purpose,
  detail,
  url,
  path,
  badge,
  children,
}: {
  found: boolean;
  name: string;
  purpose: string;
  detail?: string;
  url?: string;
  path?: string | null;
  badge?: React.ReactNode;
  children?: React.ReactNode;
}) {
  const { t } = useLang();
  return (
    <div className="rounded-xl border border-line bg-base p-3">
      <div className="flex items-start gap-3">
        {found ? (
          <CheckCircle2 className="mt-0.5 h-4 w-4 shrink-0 text-success-fg" />
        ) : (
          <XCircle className="mt-0.5 h-4 w-4 shrink-0 text-faint" />
        )}

        <div className="min-w-0 flex-1">
          <p className="flex flex-wrap items-center gap-2 text-xs font-medium text-primary">
            {name}
            {badge ?? (found ? <Badge tone="green">{t("settings.module.found")}</Badge> : <Badge>{t("settings.module.notInstalled")}</Badge>)}
          </p>
          <p className="mt-0.5 text-[11px] leading-snug text-muted">{purpose}</p>
          {detail && <p className="mt-1 text-[11px] leading-snug text-faint">{detail}</p>}
          {path && (
            <p className="mt-1 truncate font-mono text-[10px] text-disabled" title={path}>
              {path}
            </p>
          )}
        </div>

        {!found && url && (
          <a
            href={url}
            target="_blank"
            rel="noreferrer"
            className="inline-flex shrink-0 items-center gap-1 rounded-lg border border-line-mid px-2.5 py-1.5 text-[11px] font-medium text-secondary transition-colors hover:border-accent-strong hover:text-accent-soft-fg"
          >
            {t("settings.module.install")}
            <ExternalLink className="h-3.5 w-3.5" />
          </a>
        )}
      </div>
      {children && <div className="mt-2">{children}</div>}
    </div>
  );
}

const OFFICE_CHOICES: { value: OfficeEngineId; label: MessageKey }[] = [
  { value: 'auto', label: 'settings.office.option.auto' },
  { value: 'ms-office', label: 'settings.office.option.msOffice' },
  { value: 'r7-office', label: 'settings.office.option.r7' },
  { value: 'my-office', label: 'settings.office.option.myOffice' },
  { value: 'libreoffice', label: 'settings.office.option.libreoffice' },
  { value: 'wps', label: 'settings.office.option.wps' },
];

/** Как называть службу в строке «сейчас переводит». */
const PROVIDER_LABELS: Record<TranslationProvider, MessageKey> = {
  local: 'settings.provider.local',
  'deep-l': 'settings.provider.deepL',
  google: 'settings.provider.google',
  yandex: 'settings.provider.yandex',
  'open-ai': 'settings.provider.openAi',
  custom: 'settings.provider.custom',
};

/** Слово «книга» по числу: одна книга, две книги, пять книг. */
function booksWord(count: number): MessageKey {
  const tail = count % 100;
  if (tail >= 11 && tail <= 14) return 'settings.files.cache.books.many';
  switch (count % 10) {
    case 1:
      return 'settings.files.cache.books.one';
    case 2:
    case 3:
    case 4:
      return 'settings.files.cache.books.few';
    default:
      return 'settings.files.cache.books.many';
  }
}

/** Разрешения, между которыми выбирают на практике. */
const RESOLUTIONS = [75, 100, 200, 300, 600, 1200];

// ---------------------------------------------------------------------------
// Панель
// ---------------------------------------------------------------------------

export function SettingsPanel({ onClose }: { onClose: () => void }) {
  const settings = useSettings();
  const { t } = useLang();
  const [section, setSection] = useState<SectionId>('appearance');
  const [query, setQuery] = useState('');
  const [environment, setEnvironment] = useState<AppEnvironment | null>(null);
  const [failed, setFailed] = useState(false);
  const [printers, setPrinters] = useState<PrinterInfo[]>([]);
  // Сброс спрашивает: возвратить умолчания — дело необратимое.
  const [confirmReset, setConfirmReset] = useState(false);

  // Сведения об окружении можно спросить заново: кнопка «Повторить» в разделах
  // «Конвертация» и «О программе» зовёт именно это.
  const loadEnvironment = useCallback(() => {
    setFailed(false);
    api.environment().then(setEnvironment).catch(() => setFailed(true));
  }, []);

  useEffect(() => {
    loadEnvironment();
    api.listPrinters().then(setPrinters).catch(() => setPrinters([]));
  }, [loadEnvironment]);

  // Escape закрывает окно — как закрывал шторку, из которой оно выросло.
  useEscape(onClose);
  // Фокус остаётся в окне и возвращается туда, откуда окно открыли.
  const card = useRef<HTMLDivElement>(null);
  useFocusTrap(card);

  const { setTool } = useStore();

  // Модель разметки абзацев: файл могли положить в папку уже после запуска,
  // поэтому спрашиваем при каждом открытии окна, а не один раз за сеанс.
  const [layoutModel, setLayoutModel] = useState<LayoutModelStatus | null>(null);
  useEffect(() => {
    api.layoutModelStatus().then(setLayoutModel).catch(() => setLayoutModel(null));
  }, []);

  // Кэш книг: сколько он занимает и где лежит.
  const [cacheInfo, setCacheInfo] = useState<BookCacheInfo | null>(null);
  useEffect(() => {
    api.bookCacheInfo().then(setCacheInfo).catch(() => setCacheInfo(null));
  }, []);
  const clearCache = async () => {
    try {
      setCacheInfo(await api.bookCacheClear());
    } catch {
      setCacheInfo(null);
    }
  };

  // Поиск по разделам: заголовок, подсказка и слова-подсказки.
  //
  // Слова ищутся по отдельности, а не вся фраза целиком: «масштаб интерфейса»
  // должен находить оформление, хотя такой фразы в подсказке нет.
  const found = useMemo(() => {
    const words = query.trim().toLowerCase().split(/\s+/).filter(Boolean);
    if (!words.length) return SECTIONS;
    return SECTIONS.filter((item) => {
      const haystack = `${t(item.title)} ${t(item.hint)} ${t(item.keywords)}`.toLowerCase();
      return words.every((word) => haystack.includes(word));
    });
  }, [query, t]);

  // Группы разделов — в том порядке, в каком они идут в списке.
  const groups = useMemo(() => {
    const list: { name: MessageKey; items: SectionDef[] }[] = [];
    for (const item of found) {
      const last = list[list.length - 1];
      if (last && last.name === item.group) last.items.push(item);
      else list.push({ name: item.group, items: [item] });
    }
    return list;
  }, [found]);

  const current = SECTIONS.find((item) => item.id === section) ?? SECTIONS[0];
  const CurrentIcon = current.icon;

  // Поиск сузил список — показываем то, что осталось, а не прежний раздел:
  // иначе справа было бы пусто и человек подумал бы, что поиск сломан.
  useEffect(() => {
    if (!found.length) return;
    if (!found.some((item) => item.id === section)) setSection(found[0].id);
  }, [found, section]);

  return (
    <div className="fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-6">
      <div
        ref={card}
        role="dialog"
        aria-modal="true"
        aria-label={t("common.settings")}
        tabIndex={-1}
        className="flex h-full max-h-[min(92vh,860px)] w-full max-w-[min(96vw,1080px)] overflow-hidden rounded-2xl border border-line-mid bg-sunken shadow-2xl"
      >
        {/* --- Разделы слева --- */}
        <nav className="flex w-64 shrink-0 flex-col border-r border-line bg-panel">
          <div className="border-b border-line px-3 py-3">
            <p className="text-[13px] font-semibold text-primary">{t("common.settings")}</p>
            <p className="mt-0.5 text-[11px] leading-snug text-muted">
              {t("settings.window.subtitle")}
            </p>
            <div className="relative mt-2.5">
              <Search className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-faint" />
              <input
                value={query}
                onChange={(event) => setQuery(event.target.value)}
                placeholder={t("settings.window.searchPlaceholder")}
                className="w-full rounded-lg border border-line-input bg-base py-1.5 pl-8 pr-7 text-xs text-primary placeholder:text-faint focus-visible:border-accent-strong focus-visible:outline-none"
              />
              {query && (
                <button
                  type="button"
                  onClick={() => setQuery('')}
                  aria-label={t("settings.window.searchClear")}
                  className="absolute right-1.5 top-1/2 -translate-y-1/2 rounded p-1 text-faint hover:text-primary"
                >
                  <X className="h-3 w-3" />
                </button>
              )}
            </div>
          </div>

          <div className="min-h-0 flex-1 overflow-y-auto px-2 py-2">
            {groups.length === 0 && (
              <p className="px-2 py-4 text-[11px] leading-relaxed text-faint">
                {t("settings.window.notFound")}
              </p>
            )}
            {groups.map((group) => (
              <div key={group.name} className="mb-3">
                <p className="px-2 pb-1 text-[10px] font-semibold uppercase tracking-wider text-faint">
                  {t(group.name)}
                </p>
                <div className="space-y-0.5">
                  {group.items.map((item) => {
                    const Icon = item.icon;
                    const active = item.id === section;
                    return (
                      <button
                        key={item.id}
                        type="button"
                        onClick={() => setSection(item.id)}
                        aria-current={active ? 'page' : undefined}
                        // Подсказка — в шапке раздела справа; в списке она
                        // только мешала: обрезалась многоточием и выдавливала
                        // последние разделы за край окна.
                        title={t(item.hint)}
                        className={clsx(
                          'flex w-full items-center gap-2 rounded-lg px-2 py-1.5 text-left transition-colors',
                          active
                            ? 'bg-accent-soft text-accent-soft-fg'
                            : 'text-secondary hover:bg-raised hover:text-primary',
                        )}
                      >
                        <Icon className="h-3.5 w-3.5 shrink-0 opacity-80" />
                        <span className="min-w-0 truncate text-xs font-medium">{t(item.title)}</span>
                      </button>
                    );
                  })}
                </div>
              </div>
            ))}
          </div>
        </nav>

        {/* --- Содержимое справа --- */}
        <div className="flex min-w-0 flex-1 flex-col">
          <header className="flex shrink-0 items-start gap-3 border-b border-line px-5 py-3">
            <span className="mt-0.5 flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-accent-soft text-accent-soft-fg">
              <CurrentIcon className="h-4 w-4" />
            </span>
            <div className="min-w-0">
              <h2 className="text-sm font-semibold text-primary">{t(current.title)}</h2>
              <p className="mt-0.5 text-[11px] leading-relaxed text-muted">{t(current.hint)}</p>
            </div>
          </header>

          <div className="min-h-0 flex-1 overflow-y-auto px-5 py-4">
            {section === 'appearance' && <AppearanceSection />}
            {section === 'language' && <LanguageSection />}
            {section === 'viewer' && <ViewerSection />}
            {section === 'files' && (
              <FilesSection cacheInfo={cacheInfo} onClearCache={() => void clearCache()} />
            )}
            {section === 'review' && <ReviewSection />}
            {section === 'print' && <PrintSection printers={printers} />}
            {section === 'scan' && <ScanSection />}
            {section === 'translate' && (
              <TranslateSection onOpenModels={() => setTool('models')} />
            )}
            {section === 'convert' && (
              <ConvertSection environment={environment} failed={failed} retry={loadEnvironment} />
            )}
            {section === 'integration' && <IntegrationSection />}
            {section === 'about' && (
              <AboutSection
                environment={environment}
                failed={failed}
                retry={loadEnvironment}
                layoutModel={layoutModel}
                onOpenModels={() => setTool('models')}
              />
            )}
            {section === 'privacy' && <PrivacySection />}
          </div>

          <footer className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-t border-line px-5 py-3">
            <Button
              variant="ghost"
              onClick={() => {
                if (!confirmReset) {
                  setConfirmReset(true);
                  // Второй щелчок подтверждает. Забудут — кнопка сама вернётся
                  // в обычный вид, чтобы «вернуть умолчания» нельзя было
                  // случайно нажать потом, когда уже и не думали об этом.
                  window.setTimeout(() => setConfirmReset(false), 5000);
                  return;
                }
                settings.reset();
                setConfirmReset(false);
              }}
            >
              {confirmReset ? t("settings.window.resetConfirm") : t("settings.window.reset")}
            </Button>
            <Button variant="secondary" onClick={onClose}>
              {t("common.close")}
            </Button>
          </footer>
        </div>
      </div>
    </div>
  );
}

// ---------------------------------------------------------------------------
// Разделы
// ---------------------------------------------------------------------------

function AppearanceSection() {
  const { t } = useLang();
  const settings = useSettings();
  const theme = useTheme();

  return (
    <div className="space-y-5">
      <Section title={t("settings.appearance.section.theme")}>
        <Field
          label={t("settings.appearance.theme.label")}
          hint={
            theme.mode === 'system'
              ? theme.resolved === 'dark'
                ? t("settings.appearance.theme.systemDark")
                : t("settings.appearance.theme.systemLight")
              : theme.resolved === 'dark'
                ? t("settings.appearance.theme.dark")
                : t("settings.appearance.theme.light")
          }
        >
          <Segmented
            value={settings.appearance.theme}
            onChange={(theme) => settings.setAppearance({ theme })}
            options={[
              { value: 'dark', label: t("settings.appearance.theme.option.dark"), hint: t("settings.appearance.theme.option.darkHint") },
              { value: 'light', label: t("settings.appearance.theme.option.light"), hint: t("settings.appearance.theme.option.lightHint") },
              { value: 'system', label: t("settings.asWindows"), hint: t("settings.appearance.theme.option.systemHint") },
            ]}
          />
        </Field>
      </Section>

      <Section title={t("settings.appearance.section.accent")}>
        <Field
          label={t("settings.appearance.accent.label")}
          hint={
            settings.appearance.accentSource === 'windows'
              ? theme.systemAccent
                ? t("settings.appearance.accent.fromWindows", { color: theme.systemAccent })
                : t("settings.appearance.accent.noWindowsColor")
              : t("settings.appearance.accent.custom")
          }
        >
          <Segmented
            value={settings.appearance.accentSource}
            onChange={(accentSource) => settings.setAppearance({ accentSource })}
            options={[
              { value: 'windows', label: t("settings.appearance.accent.option.windows"), hint: t("settings.language.option.system") },
              { value: 'custom', label: t("settings.appearance.accent.option.custom"), hint: t("settings.appearance.accent.option.customHint") },
            ]}
          />
        </Field>

        {settings.appearance.accentSource === 'custom' && (
          <ColorInput
            label={t("settings.appearance.accent.customLabel")}
            value={settings.appearance.accent}
            onChange={(value) => settings.setAppearance({ accent: normalizeAccent(value) })}
          />
        )}

        <div className="flex items-center justify-between gap-3 rounded-xl border border-line bg-base p-3">
          <p className="text-[11px] leading-snug text-secondary">
            {t("settings.appearance.accent.current")}{' '}
            <span className="font-mono text-primary">{theme.accent}</span>
          </p>
          <Button
            variant="secondary"
            icon={<RefreshCw className="h-3.5 w-3.5" />}
            onClick={() => void theme.refresh()}
          >
            {t("settings.appearance.accent.refresh")}
          </Button>
        </div>
      </Section>

      <Section title={t("settings.appearance.section.scale")}>
        <Field
          label={t("settings.appearance.scale.label")}
          hint={t("settings.appearance.scale.hint")}
        >
          <Segmented
            value={String(settings.appearance.uiScale)}
            onChange={(value) => settings.setAppearance({ uiScale: Number(value) })}
            options={[
              { value: '0.9', label: '90%' },
              { value: '1', label: '100%' },
              { value: '1.1', label: '110%' },
              { value: '1.25', label: '125%' },
            ]}
          />
        </Field>
      </Section>
    </div>
  );
}

/**
 * Язык интерфейса.
 *
 * Отдельный раздел, а не строчка в оформлении: язык — не про вид окна, а про
 * то, на котором человек читает подписи. Рядом с темой ему не место.
 */
function LanguageSection() {
  const settings = useSettings();
  const { locale, t } = useLang();

  return (
    <div className="space-y-5">
      <Section title={t('settings.section.language.title')}>
        <Field label={t('settings.language.label')} hint={t('settings.language.hint')}>
          <Segmented
            value={settings.language}
            onChange={(value) => settings.setLanguage(value as LanguageSetting)}
            options={[
              {
                value: 'system',
                label: t('settings.language.option.system'),
                hint: t('settings.language.option.system.hint'),
              },
              { value: 'ru', label: t('settings.language.option.ru') },
              { value: 'en', label: t('settings.language.option.en') },
            ]}
          />
        </Field>

        <p className="text-[11px] leading-snug text-muted">
          {t('settings.language.current', {
            language: t(`settings.language.option.${locale}`),
          })}
        </p>
      </Section>
    </div>
  );
}

function ViewerSection() {
  const { t } = useLang();
  const settings = useSettings();

  return (
    <div className="space-y-5">
      <Section title={t("settings.viewer.section.startup")}>
        <Switch
          checked={settings.viewer.restoreSession}
          onChange={(restoreSession) => settings.setViewer({ restoreSession })}
          label={t("settings.viewer.restore.label")}
          hint={t("settings.viewer.restore.hint")}
        />

        <Switch
          checked={settings.viewer.sidebarOnStart}
          onChange={(sidebarOnStart) => settings.setViewer({ sidebarOnStart })}
          label={t("settings.viewer.sidebar.label")}
          hint={t("settings.viewer.sidebar.hint")}
        />
      </Section>

      <Section title={t("settings.viewer.section.open")}>
        <Field
          label={t("settings.viewer.fit.label")}
          hint={t("settings.viewer.fit.hint")}
        >
          <Segmented
            value={settings.viewer.defaultFit}
            onChange={(defaultFit) => settings.setViewer({ defaultFit })}
            options={[
              { value: 'width', label: t("settings.viewer.fit.option.width"), hint: t("settings.viewer.fit.option.widthHint") },
              { value: 'page', label: t("settings.viewer.fit.option.page"), hint: t("settings.viewer.fit.option.pageHint") },
              { value: 'none', label: t("settings.asIs"), hint: t("settings.viewer.fit.option.noneHint") },
            ]}
          />
        </Field>

        <Field label={t("settings.viewer.layout.label")} hint={t("settings.viewer.layout.hint")}>
          <Segmented
            value={settings.viewer.defaultLayout}
            onChange={(defaultLayout) => settings.setViewer({ defaultLayout })}
            options={[
              { value: 'continuous', label: t("settings.viewer.layout.option.continuous"), hint: t("settings.viewer.layout.option.continuousHint") },
              { value: 'single', label: t("settings.viewer.layout.option.single"), hint: t("settings.viewer.layout.option.singleHint") },
              { value: 'spread', label: t("settings.viewer.layout.option.spread"), hint: t("settings.viewer.layout.option.spreadHint") },
            ]}
          />
        </Field>
      </Section>

      <Section title={t("settings.viewer.section.modes")}>
        <ScientificMode />
        <Switch
          checked={settings.viewer.hints}
          onChange={(hints) => settings.setViewer({ hints })}
          label={t("settings.viewer.hints.label")}
          hint={t("settings.viewer.hints.hint")}
        />
      </Section>
    </div>
  );
}

/**
 * Режим научных статей: общий тумблер и тумблеры его функций.
 *
 * Функций в режиме несколько, и у каждой свой переключатель. Но человеку
 * «Режим научных статей» нужен и общий: включающий всё сразу. Поэтому
 * список функций лежит **под** общим тумблером — и там у каждой функции
 * свой тумблер, которым её можно выключить, оставив остальные.
 *
 * Общий тумблер — главный выключатель режима: пока он выключен, функции не
 * работают, а их тумблеры неактивны. Иначе вышло бы, что режим выключен,
 * а часть его функций всё равно работает.
 */
function ScientificMode() {
  const { t } = useLang();
  const settings = useSettings();
  const modeOn = settings.viewer.crossrefPreview;
  return (
    <div className="space-y-2">
      <Switch
        checked={modeOn}
        onChange={(crossrefPreview) =>
          settings.setViewer({
            crossrefPreview,
            // Включение режима включает и все его функции. Выключение — нет:
            // функцию, выключенную отдельно, общий тумблер не включает молча.
            ...(crossrefPreview ? { targetsPreview: true, abbrevHints: true } : {}),
          })
        }
        label={t("settings.viewer.scientific.label")}
        hint={t("settings.viewer.scientific.hint")}
      />
      {/* Раскрытие — на самом элементе: React не обязан уметь `onToggle` для
          `<details>`, а управляемый `open` тогда останется закрытым навсегда.
          Список раскрыт сразу — функции режима человек ищет глазами. */}
      <details open>
        <summary className="cursor-pointer select-none text-xs text-muted hover:text-secondary">
          {t("settings.viewer.scientific.functions", { count: SCIENTIFIC_FUNCTIONS.length })}
        </summary>
        <ul className="mt-2 space-y-2">
          {SCIENTIFIC_FUNCTIONS.map((item) => (
            <li key={item.id} className="rounded-lg border border-line bg-sunken px-3 py-2">
              <div className="flex items-start justify-between gap-3">
                <Switch
                  checked={settings.viewer[item.setting]}
                  onChange={(value) =>
                    settings.setViewer({ [item.setting]: value } as Partial<ViewerSettings>)
                  }
                  label={t(item.title)}
                  disabled={!modeOn}
                  hint={t(item.hint)}
                />
                {item.ready ? (
                  <Badge tone="green">{t("settings.viewer.scientific.ready")}</Badge>
                ) : (
                  <Badge tone="neutral">{t("settings.viewer.scientific.inDevelopment")}</Badge>
                )}
              </div>
              {/* Обновление справочника — часть функции подсказок: оно и
                  относится к расшифровкам сокращений, а не к просмотру. */}
              {item.id === 'glossary' && (
                <div className="mt-2 border-t border-line pt-2">
                  <TermsRefresh />
                </div>
              )}
            </li>
          ))}
        </ul>
      </details>
    </div>
  );
}

/**
 * Функции режима научных статей: что в него входит.
 *
 * У каждой функции свой тумблер, и все они перечислены здесь — рядом с
 * общим тумблером режима. Функции, которые режим ещё не доведён, показаны
 * заблокированными: человек видит, что в режиме будет, и не гадает.
 */
type ScientificSetting = 'targetsPreview' | 'abbrevHints' | 'columnZoom';

const SCIENTIFIC_FUNCTIONS = [
  {
    id: 'targets',
    title: 'settings.viewer.scientific.targets.title',
    hint: 'settings.viewer.scientific.targets.hint',
    ready: false,
    setting: 'targetsPreview',
  },
  {
    id: 'glossary',
    title: 'settings.viewer.scientific.glossary.title',
    hint: 'settings.viewer.scientific.glossary.hint',
    ready: false,
    setting: 'abbrevHints',
  },
  {
    id: 'column',
    title: 'settings.viewer.scientific.column.title',
    hint: 'settings.viewer.scientific.column.hint',
    ready: true,
    setting: 'columnZoom',
  },
] satisfies {
  id: string;
  title: MessageKey;
  hint: MessageKey;
  ready: boolean;
  setting: ScientificSetting;
}[];

/**
 * Обновление справочника сокращений Минздрава.
 *
 * Справочник подтягивается сам при первом обращении к глоссарию, а кнопка
 * нужна, чтобы обновить его после обновления на сайте. Источник — рубрикатор
 * клинических рекомендаций.
 */
function TermsRefresh() {
  const { t } = useLang();
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  return (
    <div className="mt-1 flex items-center gap-2">
      <Button
        variant="secondary"
        icon={<RefreshCw className="h-3.5 w-3.5" />}
        loading={busy}
        onClick={() => {
          setBusy(true);
          setMessage(null);
          api
            .refreshTerms()
            .then((count) => setMessage(t("settings.viewer.glossary.updated", { count })))
            .catch((error) => setMessage(t("settings.viewer.glossary.failed", { error: String(error) })))
            .finally(() => setBusy(false));
        }}
      >
        {t("settings.viewer.glossary.refresh")}
      </Button>
      {message && <span className="text-[11px] text-muted">{message}</span>}
    </div>
  );
}

function FilesSection({
  cacheInfo,
  onClearCache,
}: {
  cacheInfo: BookCacheInfo | null;
  onClearCache: () => void;
}) {
  const { t } = useLang();
  const settings = useSettings();

  return (
    <div className="space-y-5">
      <Section title={t("settings.files.section.saving")}>
        <Switch
          checked={settings.files.backupOnSave}
          onChange={(backupOnSave) => settings.setFiles({ backupOnSave })}
          label={t("settings.files.backup.label")}
          hint={t("settings.files.backup.hint")}
        />

        <Field
          label={t("settings.files.saveDir.label")}
          hint={t("settings.files.saveDir.hint")}
        >
          <div className="flex flex-wrap items-center gap-2">
            <div className="min-w-[220px] flex-1">
              <TextInput
                value={settings.files.saveDir}
                onChange={(value) => settings.setFiles({ saveDir: value })}
                placeholder={t("settings.files.saveDir.placeholder")}
                monospace
              />
            </div>
            <Button
              variant="secondary"
              onClick={async () => {
                const chosen = await api.pickDirectory(t("settings.files.saveDir.label"));
                if (chosen) settings.setFiles({ saveDir: chosen });
              }}
            >
              {t("settings.files.saveDir.choose")}
            </Button>
            {settings.files.saveDir && (
              <Button variant="ghost" onClick={() => settings.setFiles({ saveDir: '' })}>
                {t("common.reset")}
              </Button>
            )}
          </div>
        </Field>
      </Section>

      <Section title={t("settings.files.section.cache")}>
        <div className="flex items-center justify-between gap-3 rounded-xl border border-line bg-base p-3">
          <p className="text-[11px] leading-snug text-secondary">
            {t("settings.files.cache.note")}{' '}
            <span className="text-primary">
              {cacheInfo
                ? `${cacheInfo.files} ${t(booksWord(cacheInfo.files))}, ${formatBytes(cacheInfo.bytes)}`
                : '—'}
            </span>
          </p>
          <Button
            variant="secondary"
            icon={<Trash2 className="h-3.5 w-3.5" />}
            disabled={!cacheInfo || cacheInfo.files === 0}
            onClick={onClearCache}
          >
            {t("settings.files.cache.clear")}
          </Button>
        </div>
        {cacheInfo && cacheInfo.dir && (
          <p className="mt-1 truncate font-mono text-[10px] text-disabled" title={cacheInfo.dir}>
            {cacheInfo.dir}
          </p>
        )}
      </Section>
    </div>
  );
}

function ReviewSection() {
  const { t } = useLang();
  const settings = useSettings();

  return (
    <div className="space-y-5">
      <Section title={t("settings.review.section.signature")}>
        <Field
          label={t("settings.review.author.label")}
          hint={t("settings.review.author.hint")}
        >
          <TextInput
            value={settings.reviewAuthor}
            onChange={settings.setReviewAuthor}
            placeholder={t("settings.review.author.placeholder")}
          />
        </Field>
      </Section>
    </div>
  );
}

function PrintSection({ printers }: { printers: PrinterInfo[] }) {
  const { t } = useLang();
  const settings = useSettings();

  return (
    <div className="space-y-5">
      <Section title={t("settings.print.section.printer")}>
        <Field
          label={t("settings.print.printer.label")}
          hint={t("settings.print.printer.hint")}
        >
          <Select
            value={settings.print.printer}
            onChange={(printer) => settings.setPrint({ printer })}
            options={[
              { value: '', label: t("settings.appearance.theme.option.system") },
              ...printers.map((item) => ({ value: item.name, label: item.name })),
            ]}
          />
        </Field>

        <Switch
          checked={settings.print.warmUpOnStart}
          onChange={(warmUpOnStart) => settings.setPrint({ warmUpOnStart })}
          label={t("settings.print.warmup.label")}
          hint={t("settings.print.warmup.hint")}
        />
      </Section>

      <Section title={t("settings.print.section.sheet")}>
        <Field label={t("settings.print.orientation.label")} hint={t("settings.print.orientation.hint")}>
          <Segmented
            value={settings.print.orientation}
            onChange={(orientation) => settings.setPrint({ orientation })}
            options={[
              { value: 'auto', label: t("common.auto") },
              { value: 'portrait', label: t("settings.print.orientation.option.portrait") },
              { value: 'landscape', label: t("settings.print.orientation.option.landscape") },
            ]}
          />
        </Field>

        <Field label={t("settings.print.scale.label")} hint={t("settings.print.scale.hint")}>
          <Segmented
            value={settings.print.scale}
            onChange={(scale) => settings.setPrint({ scale })}
            options={[
              { value: 'fit', label: t("settings.print.scale.option.fit") },
              { value: 'actual', label: t("settings.print.scale.option.actual") },
            ]}
          />
        </Field>

        <Field label={t("settings.print.margins.label")} hint={t("settings.print.margins.hint")}>
          <Select
            value={settings.print.margins}
            onChange={(value) => settings.setPrint({ margins: value as MarginPreset })}
            options={[
              { value: 'none', label: t("settings.print.margins.option.none") },
              { value: 'normal', label: t("settings.print.margins.option.normal") },
              { value: 'narrow', label: t("settings.print.margins.option.narrow") },
              { value: 'wide', label: t("settings.print.margins.option.wide") },
              { value: 'custom', label: t("settings.print.margins.option.custom") },
            ]}
          />
        </Field>

        {settings.print.margins === 'custom' && (
          <div className="grid grid-cols-2 gap-3">
            {(
              [
                ['marginTop', t("settings.print.margins.top")],
                ['marginBottom', t("settings.print.margins.bottom")],
                ['marginLeft', t("settings.print.margins.left")],
                ['marginRight', t("settings.print.margins.right")],
              ] as const
            ).map(([key, label]) => (
              <Field key={key} label={label}>
                <NumberInput
                  value={settings.print[key]}
                  onChange={(value) => settings.setPrint({ [key]: value })}
                  min={0}
                  max={100}
                  step={1}
                />
              </Field>
            ))}
          </div>
        )}

        <Field label={t("settings.print.pagesPerSheet.label")} hint={t("settings.print.pagesPerSheet.hint")}>
          <Select
            value={String(settings.print.pagesPerSheet)}
            onChange={(value) => settings.setPrint({ pagesPerSheet: Number(value) })}
            options={[1, 2, 4, 6, 8, 16].map((count) => ({ value: String(count), label: pages(count) }))}
          />
        </Field>

        <Field label={t("settings.print.duplex.label")} hint={t("settings.print.duplex.hint")}>
          <Segmented
            value={settings.print.duplex}
            onChange={(duplex) => settings.setPrint({ duplex })}
            options={[
              { value: 'simplex', label: t("settings.print.duplex.option.simplex") },
              { value: 'long-edge', label: t("settings.print.duplex.option.longEdge") },
              { value: 'short-edge', label: t("settings.print.duplex.option.shortEdge") },
            ]}
          />
        </Field>
      </Section>

      <Section title={t("settings.print.section.copies")}>
        <Field label={t("settings.print.copies.label")} hint={t("settings.print.copies.hint")}>
          <NumberInput
            value={settings.print.copies}
            onChange={(value) => settings.setPrint({ copies: value })}
            min={1}
            max={99}
            step={1}
          />
        </Field>

        <Switch
          checked={settings.print.grayscale}
          onChange={(grayscale) => settings.setPrint({ grayscale })}
          label={t("settings.grayscale.label")}
          hint={t("settings.grayscale.printHint")}
        />
      </Section>
    </div>
  );
}

function ScanSection() {
  const { t } = useLang();
  const settings = useSettings();

  return (
    <div className="space-y-5">
      <Section title={t("settings.scan.section.scanner")}>
        <Field label={t("settings.scan.dpi.label")} hint={t("settings.scan.dpi.hint")}>
          <Select
            value={String(settings.scan.dpi)}
            onChange={(value) => settings.setScan({ dpi: Number(value) })}
            options={RESOLUTIONS.map((dpi) => ({ value: String(dpi), label: `${dpi} dpi` }))}
          />
        </Field>

        <Field label={t("settings.scan.colour.label")}>
          <Segmented
            value={settings.scan.colour}
            onChange={(colour) => settings.setScan({ colour })}
            options={[
              { value: 'colour', label: t("settings.scan.colour.option.colour"), hint: t("settings.grayscale.stampHint") },
              { value: 'grayscale', label: t("settings.grayscale.label"), hint: t("settings.grayscale.photoHint") },
              { value: 'black-and-white', label: t("settings.monochrome"), hint: t("settings.scan.colour.option.monochromeHint") },
            ]}
          />
        </Field>

        <Field label={t("settings.scan.source.label")} hint={t("settings.scan.source.hint")}>
          <Segmented
            value={settings.scan.source}
            onChange={(source) => settings.setScan({ source })}
            options={[
              { value: 'flatbed', label: t("settings.scan.source.option.flatbed") },
              { value: 'feeder', label: t("settings.scan.source.option.feeder") },
              { value: 'duplex', label: t("settings.scan.source.option.duplex") },
            ]}
          />
        </Field>

        <Field label={t("settings.scan.pages.label")} hint={t("settings.scan.pages.hint")}>
          <NumberInput
            value={settings.scan.pages}
            onChange={(value) => settings.setScan({ pages: value })}
            min={0}
            max={9999}
            step={1}
          />
        </Field>
      </Section>

      <Section title={t("settings.scan.section.frame")}>
        <Switch
          checked={settings.scan.autoDetect}
          onChange={(autoDetect) => settings.setScan({ autoDetect })}
          label={t("settings.scan.autoDetect.label")}
          hint={t("settings.scan.autoDetect.hint")}
        />

        {settings.scan.autoDetect && (
          <Field label={t("settings.scan.detectMode.label")} hint={t("settings.scan.detectMode.hint")}>
            <Segmented
              value={settings.scan.detectMode}
              onChange={(detectMode) => settings.setScan({ detectMode })}
              options={[
                { value: 'auto', label: t("common.auto"), hint: t("settings.scan.detectMode.option.autoHint") },
                { value: 'basic-only', label: t("settings.scan.detectMode.option.basic"), hint: t("settings.scan.detectMode.option.basicHint") },
                { value: 'ai-only', label: t("settings.scan.detectMode.option.ai"), hint: t("settings.scan.detectMode.option.aiHint") },
              ]}
            />
          </Field>
        )}

        <Switch
          checked={settings.scan.autoRotate}
          onChange={(autoRotate) => settings.setScan({ autoRotate })}
          label={t("settings.scan.autoRotate.label")}
          hint={t("settings.scan.autoRotate.hint")}
        />

        <Switch
          checked={settings.scan.illumination}
          onChange={(illumination) => settings.setScan({ illumination })}
          label={t("settings.scan.illumination.label")}
          hint={t("settings.scan.illumination.hint")}
        />

        <Switch
          checked={settings.scan.dewarp}
          onChange={(dewarp) => settings.setScan({ dewarp })}
          label={t("settings.scan.dewarp.label")}
          hint={t("settings.scan.dewarp.hint")}
        />

        <Field label={t("settings.scan.filter.label")} hint={t("settings.scan.filter.hint")}>
          <Segmented
            value={settings.scan.filter}
            onChange={(filter) => settings.setScan({ filter })}
            options={[
              { value: 'auto', label: t("settings.scan.filter.option.auto") },
              { value: 'original', label: t("settings.viewer.fit.option.none") },
              { value: 'magic-color', label: t("settings.scan.filter.option.magicColor") },
              { value: 'black-and-white', label: t("settings.monochrome") },
              { value: 'grayscale', label: t("settings.grayscale.label") },
            ]}
          />
        </Field>

        <Section title={t("settings.scan.section.thresholds")} collapsible defaultOpen={false}>
        <Field
          label={t("settings.scan.binarization.label")}
          hint={t("settings.scan.binarization.hint")}
        >
          <NumberInput
            value={settings.scan.binarizationStrength}
            onChange={(value) => settings.setScan({ binarizationStrength: value })}
            min={0}
            max={1}
            step={0.05}
          />
        </Field>
        <Field label={t("settings.scan.palette.label")} hint={t("settings.scan.palette.hint")}>
          <NumberInput
            value={settings.scan.paletteSize}
            onChange={(value) => settings.setScan({ paletteSize: value })}
            min={2}
            max={64}
            step={1}
          />
        </Field>
        <Field label={t("settings.scan.valueThreshold.label")} hint={t("settings.scan.valueThreshold.hint")}>
          <NumberInput
            value={settings.scan.valueThreshold}
            onChange={(value) => settings.setScan({ valueThreshold: value })}
            min={0}
            max={1}
            step={0.05}
          />
        </Field>
        <Field label={t("settings.scan.saturationThreshold.label")} hint={t("settings.scan.saturationThreshold.hint")}>
          <NumberInput
            value={settings.scan.saturationThreshold}
            onChange={(value) => settings.setScan({ saturationThreshold: value })}
            min={0}
            max={1}
            step={0.05}
          />
        </Field>
        </Section>
      </Section>

      <Section title={t("settings.scan.section.assembly")}>
        <Field label={t("settings.scan.paper.label")} hint={t("settings.scan.paper.hint")}>
          <Select
            value={settings.scan.paper}
            onChange={(paper) => settings.setScan({ paper })}
            options={[
              { value: 'auto', label: t("settings.scan.paper.option.auto") },
              { value: 'a3', label: t("settings.scan.paper.option.a3") },
              { value: 'a4', label: t("settings.scan.paper.option.a4") },
              { value: 'a5', label: t("settings.scan.paper.option.a5") },
              { value: 'letter', label: t("settings.scan.paper.option.letter") },
              { value: 'legal', label: t("settings.scan.paper.option.legal") },
            ]}
          />
        </Field>

        <Field label={t("settings.scan.insertAt.label")} hint={t("settings.scan.insertAt.hint")}>
          <Segmented
            value={settings.scan.insertAt}
            onChange={(insertAt) => settings.setScan({ insertAt })}
            options={[
              { value: 'end', label: t("settings.scan.insertAt.option.end") },
              { value: 'start', label: t("settings.scan.insertAt.option.start") },
              { value: 'after-current', label: t("settings.scan.insertAt.option.afterCurrent") },
            ]}
          />
        </Field>

        <Field label={t("settings.scan.nameTemplate.label")} hint={t("settings.scan.nameTemplate.hint")}>
          <TextInput
            value={settings.scan.nameTemplate}
            onChange={(value) => settings.setScan({ nameTemplate: value })}
          />
        </Field>
      </Section>
    </div>
  );
}

function TranslateSection({ onOpenModels }: { onOpenModels: () => void }) {
  const { t } = useLang();
  const settings = useSettings();

  return (
    <div className="space-y-5">
      {/* Нейросети — отдельным разделом и первым: мастер-выключатель должен
          быть виден раньше, чем переводчик, которым он управляет. */}
      <Section title={t("settings.ai.section")}>
        <Field label={t("settings.ai.usage.label")} hint={t("settings.ai.usage.hint")}>
          <Segmented
            value={settings.ai.usage}
            onChange={(usage) => settings.setAi({ usage })}
            options={[
              { value: 'auto', label: t("settings.ai.usage.option.auto") },
              { value: 'never', label: t("settings.ai.usage.option.never") },
            ]}
          />
        </Field>
        <Field label={t("settings.ai.provider.label")} hint={t("settings.ai.provider.hint")}>
          <Select
            value={settings.ai.executionProvider}
            onChange={(executionProvider) => settings.setAi({ executionProvider })}
            options={[
              { value: 'auto', label: t("settings.ai.provider.option.auto") },
              { value: 'cpu', label: t("settings.ai.provider.option.cpu") },
              { value: 'direct-ml', label: t("settings.ai.provider.option.directMl") },
            ]}
          />
        </Field>
      </Section>
      <Section title={t("settings.translate.section")}>
        <div className="flex items-center justify-between gap-3 rounded-xl border border-line bg-base p-3">
          <p className="text-[11px] leading-snug text-secondary">
            {t("settings.translate.current")}{' '}
            <span className="text-primary">
              {t(PROVIDER_LABELS[settings.translation.provider ?? 'local'])}
            </span>
          </p>
          <Button variant="secondary" icon={<Sparkles className="h-3.5 w-3.5" />} onClick={onOpenModels}>
            {t("settings.translate.openModels")}
          </Button>
        </div>

        <div className="grid grid-cols-2 gap-3">
          <Field label={t("settings.translate.source.label")}>
            <Select
              value={settings.translation.source ?? 'auto'}
              onChange={(source) => settings.setTranslation({ source })}
              options={[
                { value: 'auto', label: t("settings.translate.source.option.auto") },
                { value: 'ru', label: t("settings.language.option.ru") },
                { value: 'en', label: t("settings.language.option.en") },
                { value: 'de', label: t("lang.de") },
                { value: 'fr', label: t("lang.fr") },
                { value: 'es', label: t("lang.es") },
                { value: 'zh', label: t("lang.zh") },
              ]}
            />
          </Field>
          <Field label={t("settings.translate.target.label")}>
            <Select
              value={settings.translation.target ?? 'ru'}
              onChange={(target) => settings.setTranslation({ target })}
              options={[
                { value: 'ru', label: t("settings.language.option.ru") },
                { value: 'en', label: t("settings.language.option.en") },
                { value: 'de', label: t("lang.de") },
                { value: 'fr', label: t("lang.fr") },
                { value: 'es', label: t("lang.es") },
                { value: 'zh', label: t("lang.zh") },
              ]}
            />
          </Field>
        </div>
      </Section>
    </div>
  );
}

/**
 * Пункты контекстного меню проводника: конвертация документов Microsoft Office
 * в PDF и объединение выделенных файлов — документов, PDF и картинок — в один
 * PDF.
 *
 * Меню у Windows два, и они живут по-разному:
 *
 * * классическое («Показать дополнительные параметры», Shift+F10) берёт глагол
 *   из реестра — за него отвечают ветки `marinPDF_ConvertToPDF` и
 *   `marinPDF_MergeToPDF`;
 * * новое (правый щелчок без Shift) показывает только команды, заведённые
 *   пакетами MSIX, — за него отвечает пакет расширения оболочки.
 *
 * Состояние живёт в системе, а не в настройках приложения. Иначе переезд
 * папки или переустановка оставили бы выключатель во включённом состоянии,
 * а меню не работало бы. Поэтому при открытии спрашиваем ядро, а при
 * включении путь переписывается заново.
 *
 * Пункты и «открыть результат» включены по умолчанию: ядро ставит их при
 * обычном запуске, пока человек не выключил переключатель сам.
 */
function ExplorerMenuSection() {
  const { t } = useLang();
  const [enabled, setEnabled] = useState(false);
  const [modern, setModern] = useState(false);
  const [openAfter, setOpenAfter] = useState(false);
  const [ready, setReady] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let alive = true;
    Promise.all([
      api.getExplorerContextMenuStatus(),
      api.getModernContextMenuStatus(),
      api.getShellJobOpenAfter(),
    ])
      .then(([classic, modernValue, open]) => {
        if (!alive) return;
        setEnabled(classic);
        setModern(modernValue);
        setOpenAfter(open);
        setReady(true);
      })
      .catch((failure: unknown) => {
        if (!alive) return;
        setError(failure instanceof Error ? failure.message : String(failure));
        setReady(true);
      });
    return () => {
      alive = false;
    };
  }, []);

  const toggle = async (next: boolean) => {
    setBusy(true);
    setError(null);
    try {
      await api.setExplorerContextMenu(next);
      setEnabled(next);
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : String(failure));
    } finally {
      setBusy(false);
    }
  };

  const toggleModern = async (next: boolean) => {
    setBusy(true);
    setError(null);
    try {
      await api.setModernContextMenu(next);
      setModern(next);
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : String(failure));
    } finally {
      setBusy(false);
    }
  };

  const toggleOpenAfter = async (next: boolean) => {
    setBusy(true);
    setError(null);
    try {
      await api.setShellJobOpenAfter(next);
      setOpenAfter(next);
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : String(failure));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Section title={t("settings.integration.section.explorer")}>
      <Switch
        checked={enabled}
        disabled={!ready || busy}
        onChange={(next) => void toggle(next)}
        label={t("settings.integration.convert.label")}
        hint={t("settings.integration.convert.hint")}
      />
      <Switch
        checked={modern}
        disabled={!ready || busy}
        onChange={(next) => void toggleModern(next)}
        label={t("settings.integration.modern.label")}
        hint={t("settings.integration.modern.hint")}
      />
      <Switch
        checked={openAfter}
        disabled={!ready || busy}
        onChange={(next) => void toggleOpenAfter(next)}
        label={t("settings.integration.openAfter.label")}
        hint={t("settings.integration.openAfter.hint")}
      />
      {error && <Callout kind="danger">{error}</Callout>}
      <p className="text-[11px] leading-snug text-muted">
        {t("settings.integration.note")}
      </p>
    </Section>
  );
}

/**
 * Интеграция с Windows: всё, что marinPDF добавляет в систему.
 *
 * Пока здесь одно — пункты в меню Проводника. Держим их отдельно от
 * «Конвертации»: там выбирают, чем конвертировать, а здесь — где это
 * доступно.
 */
function IntegrationSection() {
  return (
    <div className="space-y-5">
      <ExplorerMenuSection />
    </div>
  );
}

/** Окружение не опросилось: говорим об этом и даём спросить заново. */
function EnvironmentFailed({ retry }: { retry: () => void }) {
  const { t } = useLang();
  return (
    <Callout kind="danger">
      <p>{t("settings.environment.failed")}</p>
      <Button className="mt-2" onClick={retry}>
        {t("settings.environment.retry")}
      </Button>
    </Callout>
  );
}

function ConvertSection({
  environment,
  failed,
  retry,
}: {
  environment: AppEnvironment | null;
  failed: boolean;
  retry: () => void;
}) {
  const { t } = useLang();
  const settings = useSettings();

  return (
    <div className="space-y-5">
      {failed && <EnvironmentFailed retry={retry} />}

      {!environment && !failed && (
        <div className="flex items-center gap-2 py-4 text-xs text-muted">
          <Spinner className="h-3.5 w-3.5" />
          {t("settings.environment.loading")}
        </div>
      )}

      {environment && (
        <>
          <Section title={t("settings.convert.section.engine")}>
            <Field
              label={t("settings.convert.engine.label")}
              hint={t("settings.convert.engine.hint")}
            >
              <Select
                value={settings.officeEngine}
                onChange={settings.setOfficeEngine}
                options={OFFICE_CHOICES.map((item) => ({ value: item.value, label: t(item.label) }))}
              />
            </Field>

            {settings.officeEngine === 'my-office' && (
              <Callout kind="warning" title={t("settings.convert.myOffice.title")}>
                {t("settings.convert.myOffice.body")}
              </Callout>
            )}
          </Section>

          <Section title={t("settings.convert.section.engines")}>
            <div className="space-y-2">
              {environment.officeEngines.map((engine) => (
                <ModuleCard
                  key={engine.id}
                  found={engine.found}
                  name={engine.name}
                  purpose={
                    engine.kind === 'com'
                      ? t("settings.convert.engine.kind.com")
                      : engine.kind === 'cli'
                        ? t("settings.convert.engine.kind.cli")
                        : t("settings.convert.engine.kind.none")
                  }
                  detail={engine.note ?? undefined}
                  url={engine.downloadUrl}
                  path={engine.path}
                  badge={
                    !engine.found ? (
                      <Badge>{t("settings.module.notInstalled")}</Badge>
                    ) : engine.headless ? (
                      <Badge tone="green">{t("settings.convert.badge.ready")}</Badge>
                    ) : (
                      <Badge tone="amber">{t("settings.convert.badge.noHeadless")}</Badge>
                    )
                  }
                />
              ))}
            </div>
          </Section>
        </>
      )}
    </div>
  );
}

/**
 * Обновление с GitHub: проверка, закачка установщика и его запуск.
 *
 * Проверка и закачка идут из ядра: политика безопасности окна наружу не
 * пускает, а установщик должен прийти с GitHub — иначе это был бы запуск
 * чужого файла.
 */
function UpdateBlock() {
  const { t } = useLang();
  const [info, setInfo] = useState<UpdateInfo | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [downloaded, setDownloaded] = useState<string | null>(null);

  const fail = useCallback((failure: unknown) => {
    setError(failure instanceof Error ? failure.message : String(failure));
  }, []);

  const check = useCallback(async () => {
    setBusy(true);
    setError(null);
    try {
      setInfo(await api.appUpdateCheck());
    } catch (failure) {
      fail(failure);
    } finally {
      setBusy(false);
    }
  }, [fail]);

  const download = useCallback(async () => {
    setBusy(true);
    setError(null);
    try {
      setDownloaded(await api.appUpdateDownload());
    } catch (failure) {
      fail(failure);
    } finally {
      setBusy(false);
    }
  }, [fail]);

  const install = useCallback(async () => {
    if (!downloaded) return;
    setBusy(true);
    setError(null);
    try {
      await api.appUpdateInstall(downloaded);
    } catch (failure) {
      fail(failure);
      setBusy(false);
      return;
    }
    // Установщик переписывает файлы программы, а программа их держит, пока
    // работает: запускает его помощник, и тот ждёт её закрытия.
    //
    // Закрывать надо главное окно — настройки живут в своём, и закрытие
    // этого окна программу не остановит.
    if (!api.isDesktop()) return;
    const { getAllWindows, getCurrentWindow } = await import('@tauri-apps/api/window');
    const windows = await getAllWindows();
    const main = windows.find((item) => item.label === 'main');
    await main?.close();
    // Окно могло остаться: человек отказался сохранять документы. Тогда
    // установку отменяем — без его решения она начаться не должна.
    await new Promise((resolve) => window.setTimeout(resolve, 1500));
    const alive = await main
      ?.isVisible()
      .catch(() => false);
    if (alive) {
      await api.appUpdateCancel().catch(() => undefined);
      setError(t('settings.about.update.postponed'));
      setBusy(false);
      return;
    }
    // Главное окно закрыто — закрываем и это: программа должна выйти, иначе
    // помощник будет ждать её закрытия впустую.
    await getCurrentWindow().close().catch(() => undefined);
  }, [downloaded, fail, t]);

  const version = info
    ? info.available
      ? t('settings.about.update.available', { version: info.latest })
      : t('settings.about.update.upToDate')
    : t('settings.about.update.hint');

  return (
    <div className="rounded-xl border border-line bg-base p-4">
      <DataRow
        label={t('settings.about.update.label')}
        value={
          <span className="text-[11px] text-secondary">
            {info
              ? t('settings.about.update.current', { version: info.current })
              : t('settings.about.update.hint')}
          </span>
        }
      />
      <p className="mt-1 text-[11px] leading-snug text-muted">{version}</p>
      {info?.notes && (
        <details className="mt-3">
          <summary className="cursor-pointer text-[11px] text-secondary">
            {t('settings.about.update.notes')}
          </summary>
          <p className="mt-2 max-h-40 overflow-auto whitespace-pre-wrap text-[11px] leading-relaxed text-muted">
            {info.notes}
          </p>
        </details>
      )}
      {downloaded && (
        <p className="mt-2 text-[11px] text-muted">
          {t('settings.about.update.downloaded', {
            name: info?.installer ?? downloaded,
            size: info?.size ? formatBytes(info.size) : '',
          })}
        </p>
      )}
      {error && (
        <div className="mt-3">
          <Callout kind="danger">{error}</Callout>
        </div>
      )}
      <div className="mt-3 flex flex-wrap gap-2">
        <Button variant="ghost" disabled={busy} onClick={() => void check()}>
          {busy ? <Spinner className="h-3.5 w-3.5" /> : <RefreshCw className="h-3.5 w-3.5" />}
          {t('settings.about.update.check')}
        </Button>
        {info?.available && !downloaded && (
          <Button disabled={busy} onClick={() => void download()}>
            {t('settings.about.update.download')}
          </Button>
        )}
        {downloaded && (
          <Button disabled={busy} onClick={() => void install()}>
            {t('settings.about.update.install')}
          </Button>
        )}
      </div>
      <p className="mt-2 text-[11px] leading-snug text-muted">
        {t('settings.about.update.close')}
      </p>
    </div>
  );
}

function AboutSection({
  environment,
  failed,
  retry,
  layoutModel,
  onOpenModels,
}: {
  environment: AppEnvironment | null;
  failed: boolean;
  retry: () => void;
  layoutModel: LayoutModelStatus | null;
  onOpenModels: () => void;
}) {
  const { t } = useLang();
  return (
    <div className="space-y-5">
      {failed && <EnvironmentFailed retry={retry} />}

      {!environment && !failed && (
        <div className="flex items-center gap-2 py-4 text-xs text-muted">
          <Spinner className="h-3.5 w-3.5" />
          {t("settings.environment.loading")}
        </div>
      )}

      {environment && (
        <>
          {/* Знак и версия — здесь им и место. В заголовок окна знак не
              кладут: строка заголовка стоит документа дороже, а brand-блок
              в настройках читается один раз, зато по делу. */}
          <div className="flex items-center gap-3 rounded-xl border border-line bg-base p-4">
            <img
              src="/logo-128.png"
              alt=""
              width={40}
              height={40}
              className="h-10 w-10 shrink-0 rounded-xl"
            />
            <div className="min-w-0">
              <p className="text-sm font-semibold text-primary">
                marinPDF
                <span className="ml-2 text-[11px] font-normal text-muted">
                  {t("settings.about.version", { version: environment.version })}
                </span>
              </p>
              <p className="mt-0.5 text-[11px] leading-relaxed text-secondary">
                {t("settings.about.description")}
              </p>
            </div>
          </div>

          <Section title={t("settings.about.section.update")}>
            <UpdateBlock />
          </Section>

          <Section title={t("settings.about.section.core")}>
            <div className="rounded-xl border border-line bg-base p-4">
              <DataRow
                label={t("settings.about.core.renderer")}
                value={
                  <span
                    className={clsx(
                      environment.pdfiumReady ? 'text-success-fg' : 'text-danger-fg',
                    )}
                  >
                    PDFium {environment.pdfium}
                  </span>
                }
              />
              <DataRow
                label={t("settings.about.core.threads")}
                value={
                  <span className="inline-flex items-center gap-1.5">
                    <Cpu className="h-3.5 w-3.5" />
                    {environment.cpuThreads}
                  </span>
                }
              />
            </div>

            {!environment.pdfiumReady && (
              <Callout kind="danger" title={t("settings.about.core.pdfiumMissing.title")}>
                {t("settings.about.core.pdfiumMissing.body")}
              </Callout>
            )}
          </Section>

          <Section title={t("settings.about.section.ocr")}>
            <ModuleCard
              found={environment.ocr.available}
              name={environment.ocr.name}
              purpose={t("settings.about.ocr.purpose")}
              detail={
                environment.ocr.available
                  ? t("settings.about.ocr.languages", {
                      languages:
                        environment.ocr.languages.map((item) => item.name).join(', ') ||
                        t("settings.about.ocr.languagesUnknown"),
                    })
                  : environment.ocr.hint
              }
              badge={
                environment.ocr.available ? (
                  <Badge tone="green">{t("settings.about.ocr.badge.builtin")}</Badge>
                ) : (
                  <Badge tone="amber">{t("settings.about.ocr.badge.noPacks")}</Badge>
                )
              }
            />
            {environment.ocr.available && !environment.ocr.hasRussian && (
              <Callout kind="warning" title={t("settings.about.ocr.russianMissing.title")}>
                {environment.ocr.hint}
              </Callout>
            )}
          </Section>

          {layoutModel && (
            <Section title={t("settings.about.section.layout")}>
              <ModuleCard
                found={layoutModel.available}
                name={t("settings.about.layout.name")}
                purpose={t("settings.about.layout.purpose")}
                detail={
                  layoutModel.available
                    ? t("settings.about.layout.modelPresent")
                    : t("settings.about.layout.modelMissing")
                }
                path={layoutModel.path}
                badge={
                  layoutModel.available ? (
                    <Badge tone="green">{t("settings.about.layout.badge.model")}</Badge>
                  ) : (
                    <Badge tone="amber">{t("settings.about.layout.badge.geometry")}</Badge>
                  )
                }
              >
                {!layoutModel.available && (
                  <Button variant="ghost" onClick={onOpenModels}>
                    {t("settings.about.layout.openModels")}
                  </Button>
                )}
              </ModuleCard>
            </Section>
          )}

          <Section title={t("settings.about.section.tools")}>
            <div className="space-y-2">
              {environment.externalTools
                .filter((tool) => tool.id !== 'libreoffice')
                .map((tool) => (
                  <ModuleCard
                    key={tool.id}
                    found={tool.found}
                    name={tool.name}
                    purpose={tool.purpose}
                    url={tool.downloadUrl}
                    path={tool.path}
                  />
                ))}
            </div>
          </Section>
        </>
      )}
    </div>
  );
}

function PrivacySection() {
  const { t } = useLang();
  const settings = useSettings();
  const cloud = settings.translation.provider !== 'local';

  return (
    <div className="space-y-5">
      <Section title={t("settings.privacy.section.network")}>
        <Callout
          kind={cloud ? 'warning' : 'success'}
          title={cloud ? t("settings.privacy.cloud.title") : t("settings.privacy.local.title")}
        >
          {cloud
            ? t("settings.privacy.cloud.body")
            : t("settings.privacy.local.body")}
        </Callout>
        <p className="text-[11px] leading-relaxed text-muted">
          {t("settings.privacy.keys")}
        </p>
      </Section>
    </div>
  );
}
