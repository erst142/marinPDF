/**
 * Окно извлечения страниц в отдельный файл.
 *
 * У извлечения есть что спросить: оставить ли страницы в документе и открыть
 * ли готовый файл вкладкой. Спрашиваем до диалога сохранения — человек видит,
 * что именно сейчас произойдёт.
 */

import { FileDown } from 'lucide-react';
import { useEffect, useState } from 'react';

import { pushModal } from '../../app/modals';
import { Button, Checkbox, Dialog, pagesSpec } from '../ui';
import { useLang } from '../../lang/react';

export interface ExtractOptions {
  /** Убрать извлечённые страницы из открытого документа. */
  remove: boolean;
  /** Открыть готовый файл новой вкладкой. */
  openInTab: boolean;
}

export function ExtractDialog({
  pages,
  total,
  onClose,
  onConfirm,
}: {
  pages: number[];
  total: number;
  onClose: () => void;
  onConfirm: (options: ExtractOptions) => void;
}) {
   const { t } = useLang();
  // Диалог на экране: жест масштаба не должен уходить в документ за ним.
  // Своего масштаба у диалога нет, поэтому жест гасится.
  useEffect(() => pushModal('organizer-extract'), []);

  const [remove, setRemove] = useState(false);
  const [openInTab, setOpenInTab] = useState(true);
  // Все страницы извлечь можно, а вот удалить их после этого — нельзя: документ
  // должен остаться непустым.
  const canRemove = pages.length < total;

  return (
    <Dialog
      title={t('viewer.organizer.extractTitle')}
      description={t('viewer.organizer.extractPages', { spec: pagesSpec(pages), count: pages.length, total: total })}
      icon={<FileDown className="h-4 w-4" />}
      onClose={onClose}
      maxWidth="max-w-lg"
      footer={
        <>
          <Button onClick={onClose}>{t('common.cancel')}</Button>
          <Button
            variant="primary"
            onClick={() => onConfirm({ remove: canRemove && remove, openInTab })}
          >
            {t('viewer.organizer.saveAs')}</Button>
        </>
      }
    >
      <div className="flex flex-col gap-3">
        <Checkbox
          checked={canRemove && remove}
          onChange={setRemove}
          disabled={!canRemove}
          label={t('viewer.organizer.removeExtracted')}
          hint={
            canRemove
              ? t('viewer.organizer.removeExtractedHint')
              : t('viewer.organizer.needOnePageDot')
          }
        />
        <Checkbox
          checked={openInTab}
          onChange={setOpenInTab}
          label={t('viewer.organizer.openInNewTab')}
          hint={t('viewer.organizer.openInNewTabHint')}
        />
      </div>
    </Dialog>
  );
}
