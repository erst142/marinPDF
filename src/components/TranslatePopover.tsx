/**
 * Окно перевода выделенного фрагмента.
 *
 * Появляется у курсора, показывает спиннер, пока идёт перевод, и закрывается
 * по клику вне области — так ведёт себя всплывающий словарь в любом читалке.
 *
 * Служба перевода берётся из настроек. Если выбран локальный движок, а модель
 * ещё не скачана, окно не притворяется сломанным: оно объясняет, что нужно
 * сделать, и ведёт на экран внешних модулей.
 *
 * Язык перевода меняется прямо в заголовке — и тот же выбор есть в меню по
 * правой кнопке («Перевести на»). Это одна настройка с панелью перевода
 * документа: выбрал немецкий здесь — и документ пойдёт на немецкий.
 */

import { Check, Copy, Languages, X } from 'lucide-react';
import { useEffect, useState } from 'react';

import { useLang } from '../lang/react';

import * as api from '../api/client';
import { LANGUAGES } from '../app/languages';
import { useSettings } from '../app/settings';
import { useStore } from '../app/store';
import { FloatingCard, type MenuPosition } from './ContextMenu';
import { Dropdown, Spinner, Tooltip } from './ui';

export function TranslatePopover({
  text,
  position,
  onClose,
}: {
  text: string;
  position: MenuPosition;
  onClose: () => void;
}) {
   const { t } = useLang();
  const { translation, setTranslation } = useSettings();
  const { setTool } = useStore();
  const [result, setResult] = useState<string | null>(null);
  const [meta, setMeta] = useState<string>('');
  const [error, setError] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    let cancelled = false;
    setResult(null);
    setError(null);

    api
      .translateText(text, translation)
      .then((response) => {
        if (cancelled) return;
        setResult(response.text);
        setMeta(`${response.provider} · ${response.source} → ${response.target}`);
      })
      .catch((failure: unknown) => {
        if (cancelled) return;
        setError(failure instanceof Error ? failure.message : String(failure));
      });

    return () => {
      cancelled = true;
    };
  }, [text, translation]);

  const copy = async () => {
    if (!result) return;
    try {
      await navigator.clipboard.writeText(result);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1500);
    } catch {
      // Буфер обмена может быть недоступен — молча ничего не делаем, текст
      // всё равно можно выделить мышью.
    }
  };

  return (
    <FloatingCard position={position} onClose={onClose} width={360} storageKey="translate">
      <div className="flex items-center gap-2 border-b border-line px-3 py-2">
        <Languages className="h-3.5 w-3.5 text-accent-soft-fg" />
        <span className="text-[11px] font-semibold text-primary">{t("dialogs.translate.to")}</span>
        <Dropdown
          value={translation.target ?? 'ru'}
          onChange={(target) => setTranslation({ target })}
          options={LANGUAGES.map((item) => ({ value: item.code, label: item.label }))}
          ariaLabel={t("dialogs.translate.language")}
          className="flex h-6 min-w-0 flex-1 cursor-pointer items-center gap-1 rounded border border-line-input bg-sunken px-1.5 text-left text-[11px] text-primary outline-none focus-visible:border-line-strong"
        />
        <Tooltip label={t('common.close')}>
          <button
            type="button"
            aria-label={t('common.close')}
            onClick={onClose}
            className="rounded p-0.5 text-muted transition-colors hover:bg-raised hover:text-primary"
          >
            <X className="h-4 w-4" />
          </button>
        </Tooltip>
      </div>

      <div className="max-h-64 overflow-y-auto px-3 py-2.5">
        <p className="mb-2 line-clamp-3 text-[11px] italic leading-relaxed text-muted">
          {text}
        </p>

        {/* Своя служба — обычно локальный сервер, и модель после каждого
            задания выгружается: первый же запрос её заново поднимает. Об этом
            надо сказать прямо, а не крутить колёсико полминуты. */}
        {!result && !error && translation.provider === 'custom' && (
          <div className="space-y-1 py-3">
            <p className="animate-pulse text-[11px] text-accent-soft-fg">{t("dialogs.translate.warming")}</p>
            <p className="text-[10px] leading-snug text-muted">
              {t('dialogs.translate.warmingHint')}</p>
          </div>
        )}
        {!result && !error && translation.provider !== 'custom' && (
          <div className="flex items-center gap-2 py-3 text-[11px] text-secondary">
            <Spinner className="h-3.5 w-3.5" />
            {t('dialogs.translate.translating')}</div>
        )}

        {error && (
          <div className="space-y-2">
            <p className="text-[11px] leading-relaxed text-danger-fg">{error}</p>
            <button
              type="button"
              onClick={() => {
                onClose();
                setTool('models');
              }}
              className="text-[11px] font-medium text-accent-soft-fg hover:underline"
            >
              {t('dialogs.translate.openModels')}</button>
          </div>
        )}

        {result && (
          <p className="whitespace-pre-wrap text-xs leading-relaxed text-primary">{result}</p>
        )}
      </div>

      {result && (
        <div className="flex items-center justify-between border-t border-line px-3 py-1.5">
          <span className="truncate text-[10px] text-faint">{meta}</span>
          <button
            type="button"
            onClick={() => void copy()}
            className="flex shrink-0 items-center gap-1.5 rounded-md px-2 py-1 text-[11px] font-medium text-secondary transition-colors hover:bg-panel hover:text-primary"
          >
            {copied ? (
              <>
                <Check className="h-3.5 w-3.5 text-success-fg" />
                {t('app.copied')}</>
            ) : (
              <>
                <Copy className="h-3.5 w-3.5" />
                {t('common.copy')}</>
            )}
          </button>
        </div>
      )}
    </FloatingCard>
  );
}
