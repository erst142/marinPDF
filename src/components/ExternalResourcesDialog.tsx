/**
 * «Книга ссылается на файлы по сети» — вопрос перед загрузкой.
 *
 * Книга может ссылаться на чужие адреса: `<img src="http://example.org/fig.png">`
 * или просто адресом строкой в тексте — так в книгах оставляют ссылки на
 * фотографии. PDF такой картинки не понимает, и без согласия человека сеть мы
 * не трогаем: файл-то чужой, а адрес в нём может быть каким угодно.
 *
 * Поэтому сначала показываем, куда пойдёт запрос: домены и число файлов.
 * Человек решает — тянуть или открыть книгу без них.
 *
 * Скачаться может только картинка: всё прочее (страница сайта, видео) в
 * PDF не положить, и на его месте останется карточка с QR-кодом.
 */

import { Globe } from 'lucide-react';
import { useCallback, useEffect, useRef } from 'react';

import { useLang } from '../lang/react';

import { useStore, type ExternalPrompt } from '../app/store';
import { Button, Dialog, useExit } from './ui';

export function ExternalResourcesDialog() {
  const { externalPrompt } = useStore();
  if (!externalPrompt) return null;
  return <Prompt prompt={externalPrompt} />;
}

function Prompt({ prompt }: { prompt: ExternalPrompt }) {
   const { t } = useLang();
  const { answerExternal } = useStore();
  const box = useRef<HTMLDivElement>(null);
  const { domains, count } = prompt;
  // Вопрос снимается из разметки сразу после ответа, поэтому ответ отложен:
  // сначала гаснет окно, и только потом вопрос исчезает.
  const { closing, requestExit } = useExit();
  const answerWith = useCallback(
    (choice: 'load' | 'skip') => requestExit(() => answerExternal(choice)),
    [requestExit, answerExternal],
  );

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      // Пока вопрос на экране, клавиши его: сочетания не должны доходить до
      // строки заголовка и корня приложения.
      event.stopImmediatePropagation();
      if (event.ctrlKey || event.metaKey || event.altKey || /^F\d+$/.test(event.key)) {
        event.preventDefault();
        return;
      }
      if (event.key === 'Escape') {
        event.preventDefault();
        answerWith('skip');
        return;
      }
      if (event.key === 'Tab') {
        const buttons = Array.from(box.current?.querySelectorAll('button') ?? []);
        if (buttons.length === 0) return;
        event.preventDefault();
        const at = buttons.indexOf(document.activeElement as HTMLButtonElement);
        const step = event.shiftKey ? -1 : 1;
        buttons[(at + step + buttons.length) % buttons.length].focus();
      }
    };
    window.addEventListener('keydown', onKey, true);
    return () => window.removeEventListener('keydown', onKey, true);
  }, [answerWith]);

  return (
    <Dialog
      title={t("dialogs.resources.title")}
      icon={<Globe className="h-5 w-5" />}
      iconTone="warning"
      labelledBy="external-title"
      role="alertdialog"
      cardRef={box}
      maxWidth="max-w-md"
      closing={closing}
      onClose={() => answerWith('skip')}
      footer={
        <>
          <Button variant="primary" autoFocus onClick={() => answerWith('load')}>
            {t('dialogs.resources.download')}</Button>
          <Button onClick={() => answerWith('skip')}>{t("dialogs.resources.openWithout")}</Button>
        </>
      }
    >
      <p id="external-detail" className="text-xs leading-relaxed text-secondary">
        {count === 1
          ? t("dialogs.resources.oneFile")
          : t('dialogs.resources.manyFiles', { count: count })}{' '}
        {t('dialogs.resources.scope')}</p>
      <p className="mt-2 text-xs leading-relaxed text-secondary">
        {t('dialogs.resources.imageOnlyFull')}</p>
      <ul className="mt-3 max-h-40 space-y-0.5 overflow-y-auto text-xs text-secondary">
        {domains.map((domain) => (
          <li key={domain} className="truncate" title={domain}>
            {domain}
          </li>
        ))}
      </ul>
    </Dialog>
  );
}
