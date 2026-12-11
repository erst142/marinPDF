/**
 * «Сохранить изменения?» — перед закрытием вкладки или окна с правками.
 *
 * Правки «на месте» живут во временной папке, пока их не перенесёт на диск
 * «Сохранить». Раньше вкладка с точкой правок закрывалась по Ctrl+W молча, а
 * вместе с ней на удаление уходила и вся работа. Спрашивает и документ,
 * открытый из временной папки (`temporary`), — даже без правок.
 *
 * Своё окно, а не системное из плагина диалогов: при закрытии окна вопрос
 * один на все документы сразу, со списком, а системный показал бы только
 * текст. Вопрос задаёт стор (`closeDocument`, закрытие окна) — здесь только
 * показ и ответ.
 */

import { FileWarning } from 'lucide-react';
import { useCallback, useEffect, useRef } from 'react';

import { useStore, type ClosePrompt } from '../app/store';
import type { MessageKey } from '../lang/areas';
import { useLang } from '../lang/react';
import { Button, Dialog, useExit } from './ui';

export function UnsavedChangesDialog() {
  const { closePrompt } = useStore();
  if (!closePrompt) return null;
  return <Prompt prompt={closePrompt} />;
}

function Prompt({ prompt }: { prompt: ClosePrompt }) {
  const { documents, quitting, answer } = prompt;
  const { t } = useLang();
  const box = useRef<HTMLDivElement>(null);
  const single = documents.length === 1 ? documents[0] : null;
  // Новому, преобразованному и временному документу «Сохранить» сначала
  // спросит имя: на диске у них своего места ещё нет. Лучше сказать заранее,
  // чем удивить.
  const needsName = documents.some((doc) => doc.isNew || doc.converted || doc.temporary);
  // Документ из временной папки спрашивает и без правок, и «правки не
  // записаны» про него было бы неправдой или полуправдой: теряется не правка,
  // а весь документ.
  const unplaced = documents.filter((doc) => doc.temporary).length;
  const detail = describe(documents.length, unplaced);
  // «Вместе с закрытием окна» — часть объяснения: при выходе из программы
  // пропадёт не только правка, но и окно, в котором она не записана.
  const windowText = quitting ? t('shell.unsaved.withWindow') : '';
  // Вопрос снимается из разметки сразу после ответа, поэтому ответ отложен:
  // сначала гаснет окно, и только потом вопрос исчезает.
  const { closing, requestExit } = useExit();
  const answerWith = useCallback(
    (kind: 'save' | 'discard' | 'cancel') => requestExit(() => answer(kind)),
    [requestExit, answer],
  );
  const title = single
    ? unplaced > 0
      ? t('shell.unsaved.titleSingleTemporary', { name: single.name })
      : t('shell.unsaved.titleSingle', { name: single.name })
    : unplaced > 0
      ? t('shell.unsaved.titleManyTemporary', { count: documents.length })
      : t('shell.unsaved.titleMany', { count: documents.length });

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      // Пока вопрос на экране, клавиши его: второе Ctrl+W, Ctrl+S или F1 не
      // должны дойти до строки заголовка и корня приложения.
      event.stopImmediatePropagation();
      // Обычно сочетаниям гасит действие по умолчанию та же строка заголовка,
      // а до неё теперь ничего не доходит — без этого Ctrl+P открыл бы печать
      // самого WebView2, а F5 перезагрузил бы страницу вместе с правками.
      // Enter и пробел не трогаем: ими нажимают кнопку.
      if (event.ctrlKey || event.metaKey || event.altKey || /^F\d+$/.test(event.key)) {
        event.preventDefault();
        return;
      }
      if (event.key === 'Escape') {
        event.preventDefault();
        answerWith('cancel');
        return;
      }
      if (event.key === 'Tab') {
        // Фокус ходит по кнопкам вопроса, а не уходит на ленту под подложкой.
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
      title={title}
      icon={<FileWarning className="h-5 w-5" />}
      iconTone="warning"
      labelledBy="unsaved-title"
      role="alertdialog"
      cardRef={box}
      maxWidth="max-w-md"
      closing={closing}
      onClose={() => answerWith('cancel')}
      footer={
        <>
          <Button variant="primary" autoFocus onClick={() => answerWith('save')}>
            {single ? t('common.save') : t('shell.unsaved.saveAll')}
          </Button>
          <Button onClick={() => answerWith('discard')}>{t('shell.unsaved.discard')}</Button>
          <Button variant="ghost" onClick={() => answerWith('cancel')}>
            {t('common.cancel')}
          </Button>
        </>
      }
    >
      {!single && (
        <ul className="mb-3 max-h-40 space-y-0.5 overflow-y-auto text-xs text-secondary">
          {documents.map((doc) => (
            <li key={doc.id} className="truncate" title={doc.originalPath}>
              {doc.name}
            </li>
          ))}
        </ul>
      )}
      <p id="unsaved-detail" className="text-xs leading-relaxed text-secondary">
        {t(detail, { window: windowText })}
        {needsName &&
          (single
            ? ` ${t('shell.unsaved.needsNameSingle')}`
            : ` ${t('shell.unsaved.needsNameMany')}`)}
      </p>
    </Dialog>
  );
}

/**
 * Что пропадёт, если не сохранить.
 *
 * Документ из временной папки на «Не сохранять» не удаляется (почему — у
 * `draftsOf` в сторе), поэтому про него не сказано «пропадёт»: он остаётся
 * там, где человек его не найдёт, пока не удалит очистка диска.
 */
function describe(total: number, unplaced: number): MessageKey {
  if (unplaced === 0) {
    return total === 1 ? 'shell.unsaved.detailSingle' : 'shell.unsaved.detailMany';
  }
  if (unplaced === total) {
    return total === 1
      ? 'shell.unsaved.detailUnplacedSingle'
      : 'shell.unsaved.detailUnplacedMany';
  }
  return 'shell.unsaved.detailMixed';
}
