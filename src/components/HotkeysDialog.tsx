/**
 * Подсказка по горячим клавишам — по F1 и с кнопки в ленте.
 *
 * Список не пишется здесь руками: он один на подсказку и на документацию
 * (`app/hotkeys.ts`). Два списка однажды разошлись бы — в подсказке осталось
 * бы сочетание, которое уже ничего не делает.
 *
 * Рамка окна — общая (`Dialog`): подложка, шапка со значком и кнопкой закрытия
 * одинаковы у всех окон приложения.
 */

import { Keyboard } from 'lucide-react';

import { SHORTCUTS } from '../app/hotkeys';
import { useLang } from '../lang/react';
import { Dialog, useExit } from './ui';

export function HotkeysDialog({ onClose }: { onClose: () => void }) {
  // Родитель убирает окно сам, поэтому закрытие отложено: сначала гаснет
  // карточка, и только потом окно исчезает.
  const { closing, requestExit } = useExit();
  const { t } = useLang();

  return (
    <Dialog
      title={t('shell.hotkeys.title')}
      description={t('shell.hotkeys.subtitle')}
      icon={<Keyboard className="h-5 w-5" />}
      closing={closing}
      onClose={() => requestExit(onClose)}
    >
      <div className="grid grid-cols-1 gap-x-8 gap-y-5 md:grid-cols-2">
        {SHORTCUTS.map((group) => (
          <section key={group.title}>
            <h3 className="mb-1.5 text-[11px] font-semibold uppercase tracking-wider text-muted">
              {t(group.title)}
            </h3>
            <dl className="space-y-1">
              {group.items.map((item) => (
                <div key={item.keys} className="flex items-baseline justify-between gap-4 text-xs">
                  <dt className="text-secondary">{t(item.action)}</dt>
                  <dd className="shrink-0">
                    <kbd className="rounded border border-line-mid bg-base px-1.5 py-0.5 font-mono text-[10px] text-secondary">
                      {item.keysLabel ? t(item.keysLabel) : item.keys}
                    </kbd>
                  </dd>
                </div>
              ))}
            </dl>
          </section>
        ))}
      </div>

      <p className="mt-5 border-t border-line pt-3 text-[11px] leading-relaxed text-muted">
        {t('shell.hotkeys.footer')}
      </p>
    </Dialog>
  );
}
