/**
 * Действия, которые уходят в систему: показать файл в проводнике и положить
 * текст в буфер обмена.
 *
 * Раньше оба вызова шли через `.catch(() => undefined)`, и кнопка на
 * переименованном или удалённом файле просто ничего не делала: ни сообщения,
 * ни следа. Теперь оба говорят, что вышло, а что нет.
 */

import * as api from '../api/client';
import { t } from '../lang/core';
import type { Notice } from './store';

/** Как стор сообщает о событии: тем же способом, что и все остальные. */
type Notify = (notice: Omit<Notice, 'id'> & { id?: string }) => unknown;

/**
 * Показать файл в проводнике.
 *
 * Ошибка здесь — обычное дело: файл переименовали, удалили или перенесли, а
 * кнопка осталась. Человек должен знать, что файл не нашёлся, а не гадать,
 * почему ничего не произошло.
 */
export function revealFile(path: string, notify: Notify): void {
  api.revealInExplorer(path).catch((error) =>
    notify({
      kind: 'error',
      title: t('app.revealFailed'),
      detail: error instanceof Error ? error.message : String(error),
    }),
  );
}

/**
 * Положить текст в буфер обмена.
 *
 * Буфер может быть недоступен — и это отказ, о котором стоит сказать:
 * молчаливое «ничего не произошло» читается как поломка приложения.
 */
export function copyText(text: string, notify: Notify): void {
  const clipboard = navigator.clipboard;
  if (!clipboard) {
    notify({
      kind: 'error',
      title: t('app.copyFailed'),
      detail: t('app.clipboardUnavailable'),
    });
    return;
  }
  clipboard
    .writeText(text)
    .then(() => notify({ kind: 'success', title: t('app.copied') }))
    .catch((error) =>
      notify({
        kind: 'error',
        title: t('app.copyFailed'),
        detail: error instanceof Error ? error.message : String(error),
      }),
    );
}
