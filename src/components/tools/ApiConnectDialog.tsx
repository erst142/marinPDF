/**
 * Окно подключения API — одно на любую службу.
 *
 * Раньше у встроенных переводчиков была своя панель с одним полем «ключ», а у
 * своих служб — своя форма с диалектами OpenAI и LibreTranslate. Яндексу не
 * хватало места ни там, ни там: токену пользователя нужен каталог Yandex
 * Cloud, и без него служба отвечала отказом, которого человек даже не видел.
 *
 * Теперь слева — вид службы, справа — ровно те поля, которые ей нужны, и
 * кнопка «Проверить», которая переводит настоящую фразу **тем, что сейчас в
 * окне**, до сохранения. Ответ службы показывается целиком: «403» без текста
 * ничего не объясняет, а текст Яндекса обычно называет и причину, и лекарство.
 *
 * Последний вид — «Произвольный HTTP»: адрес, заголовки, тело и путь к
 * переводу в ответе. Им подключается любая служба, о которой мы не знаем.
 *
 * Ключ сюда вводится, но отсюда не читается: ядро шифрует его DPAPI и
 * возвращает только признак «ключ задан». При правке пустое поле значит «тот
 * же ключ», и проверка идёт с ним.
 */

import clsx from 'clsx';
import { CheckCircle2, Globe, Plug, XCircle } from 'lucide-react';
import { useCallback, useEffect, useState, type ReactNode } from 'react';

import type { MessageKey } from '../../lang/areas';
import { useLang } from '../../lang/react';
import { t as translate } from '../../lang/core';

import * as api from '../../api/client';
import type {
  AiCapability,
  AiEndpointCheck,
  AiEndpointDialect,
  AiEndpointInput,
  AiEndpointPublic,
  AiHttpTemplate,
  AiManagerView,
} from '../../api/types';
import { Button, Field, Select, Spinner, TextArea, TextInput, useExit } from '../ui';

type PresetId =
  | 'yandex'
  | 'deep-l'
  | 'google'
  | 'google-web'
  | 'bing-web'
  | 'yandex-web'
  | 'my-memory'
  | 'open-ai'
  | 'openrouter'
  | 'compatible'
  | 'libre'
  | 'http';

interface Preset {
  id: PresetId;
  title: MessageKey;
  /** Одна строка под названием в списке слева. */
  summary: MessageKey;
  dialect: AiEndpointDialect;
  /** Адрес по умолчанию. Пусто и `addressRequired` — адрес обязателен. */
  baseUrl: string;
  addressRequired: boolean;
  addressHint: MessageKey;
  model?: string;
  /** Ключ: обязателен, по желанию или не нужен вовсе. */
  key: 'required' | 'optional';
  keyLabel: MessageKey;
  /**
   * Что сказать о ключе, кроме «где его взять».
   *
   * Где взять — не пишем: кому ключ нужен, тот знает. Остаётся только то,
   * что из окна не видно: как ключ уходит в запрос и чего ждать от службы.
   */
  keyHint?: MessageKey;
  /** Нужен ли каталог Yandex Cloud. */
  folder?: boolean;
  template?: AiHttpTemplate;
}

const HTTP_TEMPLATE: AiHttpTemplate = {
  method: 'POST',
  headers: 'Authorization: Bearer {{key}}',
  body: '{\n  "text": "{{text}}",\n  "source": "{{source}}",\n  "target": "{{target}}"\n}',
  response: 'translation',
};

const PRESETS: Preset[] = [
  {
    id: 'yandex',
    title: "dialogs.api.yandex.title",
    summary: "dialogs.api.yandex.summary",
    dialect: 'yandex',
    baseUrl: '',
    addressRequired: false,
    addressHint: "dialogs.api.yandex.addressHint",
    key: 'required',
    keyLabel: "dialogs.api.yandex.keyLabel",
    folder: true,
  },
  {
    id: 'deep-l',
    title: "dialogs.api.deepL.title",
    summary: "dialogs.api.deepL.summary",
    dialect: 'deep-l',
    baseUrl: '',
    addressRequired: false,
    addressHint: "dialogs.api.deepL.addressHint",
    key: 'required',
    keyLabel: "dialogs.api.keyLabel",
  },
  {
    id: 'google',
    title: "dialogs.api.google.title",
    summary: "dialogs.api.google.summary",
    dialect: 'google',
    baseUrl: '',
    addressRequired: false,
    addressHint: "dialogs.api.google.addressHint",
    key: 'required',
    keyLabel: "dialogs.api.keyLabel",
  },
  {
    id: 'google-web',
    title: "dialogs.api.googleWeb.title",
    summary: "dialogs.api.googleWeb.summary",
    dialect: 'google-web',
    baseUrl: '',
    addressRequired: false,
    addressHint: "dialogs.api.googleWeb.addressHint",
    key: 'optional',
    keyLabel: "dialogs.api.key",
    keyHint: "dialogs.api.googleWeb.keyHint",
  },
  {
    id: 'bing-web',
    title: "dialogs.api.bing.title",
    summary: "dialogs.api.bing.summary",
    dialect: 'bing-web',
    baseUrl: '',
    addressRequired: false,
    addressHint: "dialogs.api.bing.addressHint",
    key: 'optional',
    keyLabel: "dialogs.api.key",
    keyHint: "dialogs.api.bing.keyHint",
  },
  {
    id: 'yandex-web',
    title: "dialogs.api.yandexWeb.title",
    summary: "dialogs.api.yandexWeb.summary",
    dialect: 'yandex-web',
    baseUrl: '',
    addressRequired: false,
    addressHint: "dialogs.api.yandexWeb.addressHint",
    key: 'optional',
    keyLabel: "dialogs.api.key",
    keyHint: "dialogs.api.yandexWeb.keyHint",
  },
  {
    id: 'my-memory',
    title: "dialogs.api.myMemory.title",
    summary: "dialogs.api.myMemory.summary",
    dialect: 'my-memory',
    baseUrl: '',
    addressRequired: false,
    addressHint: "dialogs.api.myMemory.addressHint",
    key: 'optional',
    keyLabel: "dialogs.api.key",
    keyHint: "dialogs.api.myMemory.keyHint",
  },
  {
    id: 'open-ai',
    title: "dialogs.api.openAi.title",
    summary: "dialogs.api.openAi.summary",
    dialect: 'open-ai-chat',
    baseUrl: 'https://api.openai.com/v1',
    addressRequired: true,
    addressHint: "dialogs.api.openAi.addressHint",
    model: 'gpt-4o-mini',
    key: 'required',
    keyLabel: "dialogs.api.keyLabel",
  },
  {
    id: 'openrouter',
    title: "dialogs.api.openRouter.title",
    summary: "dialogs.api.openRouter.summary",
    dialect: 'open-ai-chat',
    baseUrl: 'https://openrouter.ai/api/v1',
    addressRequired: true,
    addressHint: "dialogs.api.openAi.addressHint",
    model: 'openai/gpt-4o-mini',
    key: 'required',
    keyLabel: "dialogs.api.keyLabel",
  },
  {
    id: 'compatible',
    title: "dialogs.api.compatible.title",
    summary: "dialogs.api.compatible.summary",
    dialect: 'open-ai-chat',
    baseUrl: '',
    addressRequired: true,
    addressHint: "dialogs.api.compatible.addressHint",
    model: '',
    key: 'optional',
    keyLabel: "dialogs.api.key",
    keyHint: "dialogs.api.compatible.keyHint",
  },
  {
    id: 'libre',
    title: "dialogs.api.libreTranslate.title",
    summary: "dialogs.api.custom.summary",
    dialect: 'libre-translate',
    baseUrl: 'https://libretranslate.com',
    addressRequired: true,
    addressHint: "dialogs.api.custom.addressHint",
    key: 'optional',
    keyLabel: "dialogs.api.key",
  },
  {
    id: 'http',
    title: "dialogs.api.http.title",
    summary: "dialogs.api.http.summary",
    dialect: 'http',
    baseUrl: '',
    addressRequired: true,
    addressHint: "dialogs.api.http.addressHint",
    key: 'optional',
    keyLabel: "dialogs.api.key",
    keyHint: "dialogs.api.http.keyHint",
    template: HTTP_TEMPLATE,
  },
];

/**
 * Подсказка под полем ключа.
 *
 * Где взять ключ — не пишем: кому он нужен, тот знает. Остаётся то, чего
 * из окна не видно: как ключ уходит в запрос и что останется от него здесь.
 */
function keyHint(preset: Preset): string {
  const parts = [preset.keyHint ? translate(preset.keyHint) : null, translate("dialogs.api.keyStored")];
  return parts.filter((part): part is string => Boolean(part)).join(' ');
}

/** Какой вид у сохранённой службы — по диалекту и адресу. */
function presetOf(endpoint: AiEndpointPublic): Preset {
  const byDialect = PRESETS.filter((preset) => preset.dialect === endpoint.dialect);
  if (byDialect.length === 1) return byDialect[0];
  const byUrl = byDialect.find(
    (preset) => preset.baseUrl && endpoint.baseUrl.startsWith(preset.baseUrl),
  );
  return byUrl ?? PRESETS.find((preset) => preset.id === 'compatible')!;
}

export function ApiConnectDialog({
  capability,
  editId,
  onClose,
  onSaved,
}: {
  capability: AiCapability;
  /** Служба для правки. Пусто — новая. */
  editId?: string | null;
  onClose: () => void;
  /** Свежее окно менеджера и идентификатор сохранённой службы. */
  onSaved: (view: AiManagerView, id: string | null) => void;
}) {
   const { t } = useLang();
  const [preset, setPreset] = useState<Preset>(PRESETS[0]);
  const [existing, setExisting] = useState<AiEndpointPublic | null>(null);
  const [loading, setLoading] = useState(Boolean(editId));
  // Родитель убирает окно сам, поэтому закрытие отложено: сначала гаснет
  // карточка, и только потом окно исчезает.
  const { closing, requestExit } = useExit();
  const close = useCallback(() => requestExit(onClose), [requestExit, onClose]);

  const [title, setTitle] = useState('');
  const [baseUrl, setBaseUrl] = useState(preset.baseUrl);
  const [model, setModel] = useState(preset.model ?? '');
  const [apiKey, setApiKey] = useState('');
  const [folderId, setFolderId] = useState('');
  const [template, setTemplate] = useState<AiHttpTemplate>(HTTP_TEMPLATE);

  const [check, setCheck] = useState<AiEndpointCheck | null>(null);
  const [testing, setTesting] = useState(false);
  const [saving, setSaving] = useState(false);
  const [failure, setFailure] = useState<string | null>(null);

  // Правка: подтягиваем всё, кроме ключа, — его ядро не отдаёт.
  useEffect(() => {
    if (!editId) return;
    let cancelled = false;
    api
      .aiGetEndpoint(editId)
      .then((found) => {
        if (cancelled || !found) return;
        const kind = presetOf(found);
        setExisting(found);
        setPreset(kind);
        setTitle(found.title);
        setBaseUrl(found.baseUrl);
        setModel(found.model);
        setFolderId(found.folderId ?? '');
        setTemplate(found.template ?? HTTP_TEMPLATE);
      })
      .catch((error: unknown) => setFailure(error instanceof Error ? error.message : String(error)))
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [editId]);

  // Escape закрывает окно, как любое другое в приложении.
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'Escape') close();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [close]);

  const choose = (next: Preset) => {
    setPreset(next);
    setBaseUrl(next.baseUrl);
    setModel(next.model ?? '');
    setTemplate(next.template ?? HTTP_TEMPLATE);
    setCheck(null);
    setFailure(null);
  };

  const input = (): AiEndpointInput => ({
    id: existing?.id ?? null,
    title: title.trim() || t(preset.title),
    capability,
    baseUrl: baseUrl.trim(),
    model: model.trim(),
    dialect: preset.dialect,
    enabled: existing?.enabled ?? true,
    apiKey: apiKey.trim() || null,
    folderId: preset.folder ? folderId.trim() || null : null,
    template: preset.dialect === 'http' ? template : null,
  });

  const keyKnown = Boolean(apiKey.trim()) || Boolean(existing?.hasKey);
  const incomplete =
    (preset.addressRequired && !baseUrl.trim()) ||
    (preset.dialect === 'open-ai-chat' && !model.trim()) ||
    (preset.key === 'required' && !keyKnown) ||
    (preset.dialect === 'http' && !template.response.trim());

  const test = async () => {
    setTesting(true);
    setCheck(null);
    try {
      setCheck(await api.aiTestConnection(input()));
    } catch (error) {
      setCheck({ ok: false, message: error instanceof Error ? error.message : String(error) });
    } finally {
      setTesting(false);
    }
  };

  const save = async () => {
    setSaving(true);
    setFailure(null);
    try {
      const before = await api.aiManagerView(capability).catch(() => null);
      const known = new Set(before?.models.map((card) => card.id) ?? []);
      const view = await api.aiSaveEndpoint(input(), capability);
      const created =
        existing?.id ??
        view.models.find((card) => card.origin === 'user-endpoint' && !known.has(card.id))?.id ??
        null;
      onSaved(view, created);
    } catch (error) {
      setFailure(error instanceof Error ? error.message : String(error));
    } finally {
      setSaving(false);
    }
  };

  return (
    <div
      className={clsx(
        'fixed inset-0 z-[60] flex items-center justify-center bg-black/60 p-6',
        closing && 'mp-anim-backdrop-out',
      )}
      role="dialog"
      aria-modal="true"
      aria-label={t("dialogs.api.ariaLabel")}
    >
      <div
        className={clsx(
          'flex h-full max-h-[min(88vh,720px)] w-full max-w-[880px] overflow-hidden rounded-2xl border border-line-mid bg-sunken shadow-2xl',
          closing ? 'mp-anim-dialog-out' : 'mp-anim-dialog',
        )}
      >
        <aside className="flex w-60 shrink-0 flex-col border-r border-line bg-base/40">
          <header className="flex items-center gap-2.5 border-b border-line px-4 py-3">
            <span className="flex h-7 w-7 shrink-0 items-center justify-center rounded-lg bg-accent-soft text-accent-soft-fg">
              <Plug className="h-5 w-5" />
            </span>
            <h2 className="text-sm font-semibold text-primary">
              {existing ? t("dialogs.api.editService") : t("dialogs.api.connect")}
            </h2>
          </header>
          <nav className="flex min-h-0 flex-1 flex-col gap-1 overflow-y-auto p-2">
            {PRESETS.map((item) => (
              <button
                key={item.id}
                type="button"
                // Вид сохранённой службы не меняется: у Яндекса и OpenAI
                // разные поля, и правка превратилась бы в новую службу под
                // старым именем.
                disabled={Boolean(existing) && item.id !== preset.id}
                onClick={() => choose(item)}
                className={clsx(
                  'rounded-lg px-3 py-2 text-left transition-colors disabled:cursor-not-allowed disabled:opacity-30',
                  preset.id === item.id
                    ? 'bg-accent-soft text-accent-soft-fg'
                    : 'text-secondary hover:bg-panel hover:text-primary',
                )}
              >
                <span className="flex items-center gap-1.5 text-xs font-medium">
                  {item.id === 'http' && <Globe className="h-3.5 w-3.5" />}
                  {item.title}
                </span>
                <span className="block text-[10px] leading-snug text-muted">
                  {item.summary}
                </span>
              </button>
            ))}
          </nav>
        </aside>

        <section className="flex min-w-0 flex-1 flex-col">
          <div className="min-h-0 flex-1 space-y-4 overflow-y-auto p-5">
            {loading ? (
              <div className="flex items-center gap-2 text-xs text-muted">
                <Spinner /> {t('dialogs.api.reading')}</div>
            ) : (
              <>
                <div>
                  <p className="text-sm font-semibold text-primary">{t(preset.title)}</p>
                  <p className="text-[11px] text-muted">{t(preset.summary)}</p>
                </div>

                <Field label={t("dialogs.api.nameLabel")} hint={t("dialogs.api.nameHint")}>
                  <TextInput value={title} onChange={setTitle} placeholder={t(preset.title)} />
                </Field>

                <Field
                  label={preset.key === 'required' ? t(preset.keyLabel) : t('dialogs.api.optionalSuffix', { label: t(preset.keyLabel) })}
                  hint={keyHint(preset)}
                >
                  <TextInput
                    value={apiKey}
                    onChange={setApiKey}
                    type="password"
                    placeholder={existing?.hasKey ? t("dialogs.api.keyStoredPlaceholder") : t("dialogs.api.keyPlaceholder")}
                  />
                </Field>

                {preset.folder && (
                  <Field
                    label={t("dialogs.api.folderLabel")}
                    hint={t("dialogs.api.folderHint")}
                  >
                    <TextInput value={folderId} onChange={setFolderId} placeholder="b1g…" monospace />
                  </Field>
                )}

                <Field label={t("dialogs.api.addressLabel")} hint={t(preset.addressHint)}>
                  <TextInput
                    value={baseUrl}
                    onChange={setBaseUrl}
                    placeholder={preset.addressRequired ? t("dialogs.api.addressPlaceholder") : t("dialogs.api.addressPlaceholderDefault")}
                    monospace
                  />
                </Field>

                {preset.dialect === 'open-ai-chat' && (
                  <Field label={t("dialogs.api.modelLabel")} hint={t("dialogs.api.modelHint")}>
                    <TextInput value={model} onChange={setModel} placeholder={preset.model || t("dialogs.api.modelPlaceholder")} monospace />
                  </Field>
                )}

                {preset.dialect === 'http' && (
                  <TemplateFields template={template} onChange={setTemplate} />
                )}

                {check && (
                  <div
                    className={clsx(
                      'flex gap-2 rounded-lg border px-3 py-2.5 text-xs leading-relaxed',
                      check.ok
                        ? 'border-success-line bg-success-soft text-success-fg'
                        : 'border-danger-line bg-danger-soft text-danger-fg',
                    )}
                  >
                    {check.ok ? (
                      <CheckCircle2 className="mt-0.5 h-3.5 w-3.5 shrink-0" />
                    ) : (
                      <XCircle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
                    )}
                    {/* Текст ответа выделяется и копируется: с ним человек
                        пойдёт в поддержку службы или в консоль облака. */}
                    <p className="min-w-0 select-text break-words">{check.message}</p>
                  </div>
                )}
                {failure && (
                  <p className="select-text rounded-lg border border-danger-line bg-danger-soft px-3 py-2.5 text-xs text-danger-fg">
                    {failure}
                  </p>
                )}
              </>
            )}
          </div>

          <footer className="flex shrink-0 items-center justify-between gap-2 border-t border-line px-5 py-3">
            <p className="text-[10px] leading-snug text-faint">
              {t('dialogs.api.checkHint')}</p>
            <div className="flex shrink-0 gap-2">
              <Button variant="ghost" onClick={close}>
                {t('common.cancel')}</Button>
              <Button loading={testing} disabled={loading || incomplete} onClick={() => void test()}>
                {t('dialogs.api.check')}</Button>
              <Button
                variant="primary"
                loading={saving}
                disabled={loading || incomplete}
                onClick={() => void save()}
              >
                {existing ? t("dialogs.api.save") : t('dialogs.api.connectButton')}
              </Button>
            </div>
          </footer>
        </section>
      </div>
    </div>
  );
}

function TemplateFields({
  template,
  onChange,
}: {
  template: AiHttpTemplate;
  onChange: (template: AiHttpTemplate) => void;
}) {
   const { t } = useLang();
  const set = (patch: Partial<AiHttpTemplate>) => onChange({ ...template, ...patch });
  return (
    <div className="space-y-3 rounded-xl border border-line bg-base/50 p-3">
      <p className="text-[11px] leading-snug text-secondary">
        <Placeholders text={t('dialogs.api.placeholders')} />
      </p>
      <div className="grid gap-3 sm:grid-cols-[8rem_1fr]">
        <Field label={t("dialogs.api.methodLabel")}>
          <Select
            value={template.method}
            onChange={(method) => set({ method })}
            options={[
              { value: 'POST', label: 'POST' },
              { value: 'GET', label: 'GET' },
              { value: 'PUT', label: 'PUT' },
            ]}
          />
        </Field>
        <Field label={t("dialogs.api.responseLabel")} hint={t('dialogs.api.responseHint')}>
          <TextInput value={template.response} onChange={(response) => set({ response })} monospace />
        </Field>
      </div>
      <Field label={t("dialogs.api.headersLabel")} hint={t("dialogs.api.headersHint")}>
        <TextArea
          value={template.headers}
          onChange={(headers) => set({ headers })}
          rows={2}
          monospace
          className="text-xs"
        />
      </Field>
      {template.method !== 'GET' && (
        <Field label={t("dialogs.api.bodyLabel")} hint={t("dialogs.api.bodyHint")}>
          <TextArea
            value={template.body}
            onChange={(body) => set({ body })}
            rows={6}
            monospace
            className="text-xs"
          />
        </Field>
      )}
    </div>
  );
}

function Code({ children }: { children: ReactNode }) {
  return <code className="rounded bg-panel px-1 font-mono text-[10px] text-primary">{children}</code>;
}

/**
 * Текст с подстановками — имена в «фигурных скобках» показываем кодом.
 *
 * Словарь отдаёт подстановки как есть: «{{text}}», «{{source}}». Разбирать их
 * на части приходится здесь — иначе в английском интерфейсе подстановки
 * остались бы в русском виде.
 */
function Placeholders({ text }: { text: string }) {
  return (
    <>
      {text.split(/(\{\{\w+\}\})/g).map((part, index) =>
        part.startsWith('{{') ? <Code key={index}>{part}</Code> : part,
      )}
    </>
  );
}
