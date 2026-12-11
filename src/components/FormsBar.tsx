/**
 * Панель заполнения форм: сколько полей в документе и кнопка записи.
 *
 * Живёт над листом, а не в ленте: заполняют форму, глядя на неё, и искать
 * кнопку наверху не нужно.
 */

import { useForms } from '../app/forms';
import { useView } from '../app/view';
import { useLang } from '../lang/react';
import { Button } from './ui';

export function FormsBar() {
  const { t } = useLang();
  const forms = useForms();
  const view = useView();
  if (!view.formMode || forms.fields.length === 0) return null;

  return (
    <div className="pointer-events-auto absolute right-4 top-4 z-30 flex items-center gap-2 rounded-xl border border-line bg-base/95 px-3 py-2 shadow-lg shadow-black/10">
      <span className="text-[11px] text-muted">
        {t('editor.forms.bar.count', { count: forms.fields.length })}
        {forms.dirty && t('editor.forms.bar.changed')}
      </span>
      <Button
        variant="primary"
        loading={forms.saving}
        disabled={!forms.dirty}
        onClick={() => void forms.save()}
      >
        {t('editor.forms.bar.save')}
      </Button>
      <Button variant="ghost" onClick={() => view.setFormMode(false)}>
        {t('editor.close')}
      </Button>
    </div>
  );
}
