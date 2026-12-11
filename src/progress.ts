/**
 * Окно прогресса: конвертация и объединение, запущенные из проводника.
 *
 * Программа в этом запуске поднимает одно окно — это. Оно рисует ход
 * работы по событию `app://shell-progress` и закрывается, когда работа
 * кончена.
 *
 * ## Порядок действий
 *
 * Сначала подписка, потом сигнал «можно начинать» (`shellProgressReady`).
 * Иначе первые шаги — а это первый файл — уедут в пустоту: ядро начнёт
 * работать раньше, чем страница успеет подписаться, и человек увидит окно
 * без движения.
 */

import * as api from './api/client';
import { initLocale, t } from './lang/core';
import type { ShellProgress } from './api/types';

// Окно живёт отдельно от приложения: язык берём из настроек сами.
initLocale();

const title = document.getElementById('title');
const bar = document.getElementById('bar');
const fill = document.getElementById('fill');
const file = document.getElementById('file');
const message = document.getElementById('message');
const close = document.getElementById('close') as HTMLButtonElement | null;

/**
 * Рисует состояние работы.
 *
 * Полоса при нескольких файлах показывает счётчик, при одном — просто бежит:
 * процентов не знает никто, движок конвертации о ходе не рассказывает.
 */
function render(progress: ShellProgress): void {
  if (title) {
    // Заголовок — название операции; при неудаче его меняем на «Не
    // получилось», потому что дальше идёт текст ошибки.
    title.textContent = progress.state === 'failed' ? t('app.progress.failed') : progress.title;
  }
  if (file) {
    file.textContent = progress.file ?? '';
  }
  if (bar && fill) {
    const known = progress.total > 1 && progress.state === 'working';
    bar.classList.toggle('busy', !known && progress.state === 'working');
    if (progress.state === 'done') {
      fill.style.width = '100%';
    } else if (known) {
      fill.style.width = `${Math.round((progress.done / progress.total) * 100)}%`;
    } else if (progress.state !== 'working') {
      fill.style.width = '0%';
    }
  }
  if (message) {
    message.textContent = progress.message ?? '';
    message.classList.toggle('bad', progress.state === 'failed');
  }
  // Кнопка нужна только при неудаче: ошибку надо прочитать, а «Готово» само
  // закрывает окно.
  if (close) {
    close.hidden = progress.state !== 'failed';
  }
}

/** Закрывает окно: работа закончена или человек прочитал ошибку. */
async function closeWindow(): Promise<void> {
  const { getCurrentWindow } = await import('@tauri-apps/api/window');
  await getCurrentWindow().close();
}

close?.addEventListener('click', () => {
  void closeWindow();
});

api
  .onShellProgress((progress) => render(progress))
  .then(() => api.shellProgressReady())
  .catch((error) => {
    if (message) {
      message.textContent = t('app.progress.startFailed', { error });
      message.classList.add('bad');
    }
  });
