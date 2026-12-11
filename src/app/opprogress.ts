import { useEffect, useMemo, useState } from 'react';

import { onOpProgress } from '../api/client';
import type { OpProgress } from '../api/types';
import type { MessageKey } from '../lang/areas';
import { t as translate } from '../lang/core';

/**
 * Протокольные токены ядра — фазы хода работы и его единицы.
 *
 * Ядро присылает их по-русски: это часть протокола, а не надпись
 * интерфейса. Сравнивать надо с этими токенами, а не с переводом надписи:
 * по переводу фаза «страницы» в английском интерфейсе не нашлась бы
 * никогда, и полоса прогресса молча показывала бы «Обработано страниц».
 */
const PHASE_WRITING = 'запись'; // lang-allow: протокольный токен фазы из ядра
const PHASE_PAGES = 'страницы'; // lang-allow: протокольный токен фазы из ядра

/**
 * Единица хода работы из ядра → ключ надписи.
 *
 * Единица приходит по-русски («страниц», «изображений»). В английской фразе
 * «Processed …» русское слово смотрелось бы чужеродно, поэтому оно
 * переводится по карте; неизвестная единица показывается как пришла.
 */
const UNIT_KEYS: Record<string, MessageKey> = {
  'страниц': 'app.progress.unit.pages', // lang-allow: протокольная единица из ядра
  'изображений': 'app.progress.unit.images', // lang-allow: протокольная единица из ядра
};

/** Ход работы в том виде, в каком его ждёт панель инструмента. */
export interface OpProgressView {
  /** Доля от 0 до 1 — именно её ждёт `ProgressBar`. */
  value: number;
  /** Подпись слева от процента. */
  label?: string;
}

/**
 * Ход работы одной операции.
 *
 * Событие общее на все инструменты (`op://progress`), поэтому подписчик
 * смотрит на имя операции и берёт только своё. Пока операция не началась,
 * подписки нет вовсе — панель и без неё знает, что ничего не идёт.
 *
 * `active` — идёт ли операция сейчас. С его помощью прошлый ход работы
 * стирается: у второго запуска свой счётчик, а не тот, что остался от
 * первого.
 *
 * `jobId` — номер своего задания. Событие общее на все инструменты, а одна и
 * та же операция может идти из двух мест сразу (из панели и из пакета), поэтому
 * панель берёт только ход своего задания — как у распознавания.
 */
export function useOpProgress(
  op: string,
  active?: boolean,
  jobId?: string | null,
): OpProgressView | undefined {
  const [message, setMessage] = useState<OpProgress | null>(null);

  useEffect(() => {
    let alive = true;
    const stop = onOpProgress((progress) => {
      if (!alive || progress.op !== op) return;
      if (jobId && progress.jobId !== jobId) return;
      setMessage(progress);
    });
    return () => {
      alive = false;
      void stop.then((off) => off()).catch(() => undefined);
    };
  }, [op, jobId]);

  useEffect(() => {
    if (active) setMessage(null);
  }, [active]);

  return useMemo(() => viewOf(message), [message]);
}

/**
 * Перевести сообщение ядра в вид панели.
 *
 * Фаза «запись» идёт последней: все страницы к этому моменту уже готовы,
 * поэтому полоса показывает сотню, а подпись — что пишется файл.
 */
function viewOf(message: OpProgress | null): OpProgressView | undefined {
  if (!message) return undefined;
  if (message.phase === PHASE_WRITING) return { value: 1, label: translate('app.progress.writing') };
  if (message.total <= 0) return undefined;

  // Номер страницы показываем, только когда он не совпадает со счётчиком:
  // при сплошном проходе это одна и та же цифра, а вот при работе с
  // выбранными страницами она единственная, что говорит о текущей.
  const page = message.page && message.page !== message.done ? translate('tools.translate.progressPage', { page: message.page }) : '';
  const label =
    message.phase === PHASE_PAGES
      ? translate('app.progress.pages', { done: message.done, total: message.total })
      : translate('app.progress.processed', {
          unit: unitLabel(message.unit),
          done: message.done,
          total: message.total,
        });
  return {
    value: Math.min(Math.max(message.done / message.total, 0), 1),
    label: `${label}${page}`,
  };
}

/** Единица хода работы по-русски из ядра → слово надписи на языке интерфейса. */
function unitLabel(unit: string): string {
  const key = UNIT_KEYS[unit];
  return key ? translate(key) : unit;
}
