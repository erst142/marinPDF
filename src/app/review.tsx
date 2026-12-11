/**
 * Рецензирование активного документа: список пометок с комментариями и
 * действия над ними.
 *
 * Пометки живут в самом файле — аннотациями (`editor::review` в ядре), — и
 * каждое действие идёт правкой «на месте», как разметка: документ
 * переоткрывается на результат, отмена — Ctrl+Z, на диск — «Сохранить».
 * Список после правки перечитывается сам: правка меняет путь документа, а
 * путь — единственная зависимость загрузки.
 *
 * Окно правок, значки на листе и поле нового примечания читают одно и то же
 * отсюда — поэтому это контекст, а не состояние окна.
 */

import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useState,
  type ReactNode,
} from 'react';

import * as api from '../api/client';
import type { ReviewMark, ReviewThread } from '../api/types';
import { useLang } from '../lang/react';
import { useSettings } from './settings';
import { useStore } from './store';

interface ReviewValue {
  threads: ReviewThread[];
  loading: boolean;
  /** Подпись под примечаниями: из настроек или «Рецензент». */
  author: string;
  open: number;
  add: (mark: Omit<ReviewMark, 'author'>) => Promise<boolean>;
  reply: (thread: ReviewThread, text: string) => Promise<boolean>;
  setDone: (thread: ReviewThread, done: boolean) => Promise<boolean>;
  edit: (page: number, id: string, text: string) => Promise<boolean>;
  remove: (page: number, id: string) => Promise<boolean>;
  /** Убрать разом выполненные или все — одной правкой документа. */
  clear: (doneOnly: boolean) => Promise<boolean>;
}

const ReviewContext = createContext<ReviewValue | null>(null);

export function ReviewProvider({ children }: { children: ReactNode }) {
  const { t } = useLang();
  const { active, editInPlace } = useStore();
  const settings = useSettings();
  const [threads, setThreads] = useState<ReviewThread[]>([]);
  const [loading, setLoading] = useState(false);
  const author = settings.reviewAuthor.trim() || t('editor.review.author');

  // В зависимостях — только примитивы: объект документа меняется на каждое
  // обновление стора, и эффект отменял бы собственный запрос (см. «Грабли»).
  const path = active?.info ? active.path : null;
  const password = active?.password ?? null;
  useEffect(() => {
    if (!path) {
      setThreads([]);
      return;
    }
    let cancelled = false;
    setLoading(true);
    api
      .reviewList({ path, pages: null, password })
      .then((list) => {
        if (!cancelled) setThreads(list);
      })
      .catch(() => {
        if (!cancelled) setThreads([]);
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [path, password]);

  const change = useCallback(
    async (title: string, run: Parameters<typeof editInPlace>[2]) => {
      if (!active) return false;
      return editInPlace(active, title, run);
    },
    [active, editInPlace],
  );

  const add = useCallback(
    (mark: Omit<ReviewMark, 'author'>) =>
      change(t('editor.review.comment'), (source, output) => api.reviewAdd(source, { ...mark, author }, output)),
    [author, change, t],
  );

  const reply = useCallback(
    (thread: ReviewThread, text: string) =>
      change(t('editor.review.reply.title'), (source, output) =>
        api.reviewReply(source, { page: thread.page, thread: thread.id, text, author }, output),
      ),
    [author, change, t],
  );

  const setDone = useCallback(
    (thread: ReviewThread, done: boolean) =>
      change(done ? t('editor.review.done.title') : t('editor.review.reopen.title'), (source, output) =>
        api.reviewSetState(source, { page: thread.page, thread: thread.id, done, author }, output),
      ),
    [author, change, t],
  );

  const edit = useCallback(
    (page: number, id: string, text: string) =>
      change(t('editor.review.edit.title'), (source, output) => api.reviewEdit(source, { page, id, text }, output)),
    [change, t],
  );

  const remove = useCallback(
    (page: number, id: string) =>
      change(t('editor.review.remove.title'), (source, output) => api.reviewDelete(source, { page, id }, output)),
    [change, t],
  );

  const clear = useCallback(
    (doneOnly: boolean) =>
      change(doneOnly ? t('editor.review.clearDone.title') : t('editor.review.clearAll.title'), (source, output) =>
        api.reviewClear(source, { doneOnly }, output),
      ),
    [change, t],
  );

  const value = useMemo<ReviewValue>(
    () => ({
      threads,
      loading,
      author,
      open: threads.filter((thread) => !thread.done).length,
      add,
      reply,
      setDone,
      edit,
      remove,
      clear,
    }),
    [threads, loading, author, add, reply, setDone, edit, remove, clear],
  );

  return <ReviewContext.Provider value={value}>{children}</ReviewContext.Provider>;
}

export function useReview(): ReviewValue {
  const value = useContext(ReviewContext);
  if (!value) throw new Error('useReview используется вне ReviewProvider');
  return value;
}

/** Время примечания по-человечески: «17.10.2026, 14:05». */
export function formatReviewDate(iso: string | null): string {
  if (!iso) return '';
  const match = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2})/.exec(iso);
  if (!match) return '';
  const [, year, month, day, hour, minute] = match;
  return `${day}.${month}.${year}, ${hour}:${minute}`;
}
