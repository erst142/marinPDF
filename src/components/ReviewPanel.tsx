/**
 * Окно рецензирования: список правок и примечаний документа — как область
 * примечаний в Word, только всплывающим окном, а не колонкой справа.
 *
 * Колонка справа была бы ещё одной шторкой, которая сжимает лист. Окно
 * висит над документом, его можно утащить за заголовок туда, где оно не
 * закрывает нужное, и свернуть одним нажатием.
 *
 * У каждой правки — то, к какому тексту она относится (цитата из-под
 * пометки), сам комментарий, автор и время, ответы и отметка «Выполнено».
 * Щелчок по правке ведёт к её странице и подсвечивает пометку на листе.
 */

import clsx from 'clsx';
import {
  Check,
  ChevronDown,
  ChevronUp,
  Eraser,
  MessageSquarePlus,
  MessagesSquare,
  MoreHorizontal,
  Pencil,
  Square,
  Trash2,
  X,
} from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';

import type { ReviewThread } from '../api/types';
import { isTypingTarget, signal, SIGNALS } from '../app/hotkeys';
import { formatReviewDate, useReview } from '../app/review';
import { useSettings } from '../app/settings';
import { useStore } from '../app/store';
import { undoInField, useTextHistory } from '../app/textundo';
import { useView } from '../app/view';
import type { MessageKey } from '../lang/areas';
import { useLang } from '../lang/react';
import { ContextMenu, type MenuAction, type MenuPosition } from './ContextMenu';
import { Spinner, Tooltip, isComposingEvent, useEscape, useFocusTrap, usePresence } from './ui';

type Filter = 'all' | 'open' | 'done';

const FILTERS: { value: Filter; label: MessageKey }[] = [
  { value: 'all', label: 'editor.review.filter.all' },
  { value: 'open', label: 'editor.review.filter.open' },
  { value: 'done', label: 'editor.review.filter.done' },
];

export function ReviewPanel() {
  const { t } = useLang();
  const view = useView();
  const review = useReview();
  const settings = useSettings();
  const { active } = useStore();
  const [filter, setFilter] = useState<Filter>('all');
  // История набора в поле подписи: своя отмена браузера в контролируемом
  // поле не работает.
  const authorHistory = useTextHistory();
  const [collapsed, setCollapsed] = useState(false);
  // Окно стоит у правого края под лентой; утащенное — там, куда утащили.
  const [place, setPlace] = useState<{ x: number; y: number } | null>(null);
  const dragFrom = useRef<{ x: number; y: number; place: { x: number; y: number } } | null>(null);
  const shell = useRef<HTMLDivElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const [cleanup, setCleanup] = useState<MenuPosition | null>(null);
  // «Удалить все» спрашивает ещё раз: это все правки документа, и чужие тоже.
  const [confirmAll, setConfirmAll] = useState(false);

  // Delete — удалить выбранную правку, как примечание в Word. Отмена — Ctrl+Z.
  useEffect(() => {
    if (!view.reviewOpen || !view.reviewFocus) return;
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== 'Delete' || isTypingTarget(event.target)) return;
      const thread = review.threads.find((item) => item.id === view.reviewFocus);
      if (!thread) return;
      event.preventDefault();
      view.setReviewFocus(null);
      void review.remove(thread.page, thread.id);
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [view, review]);

  const shown = useMemo(
    () =>
      review.threads.filter((thread) =>
        filter === 'all' ? true : filter === 'open' ? !thread.done : thread.done,
      ),
    [review.threads, filter],
  );

  // Выбранная на листе правка — в поле зрения списка.
  useEffect(() => {
    if (!view.reviewFocus) return;
    const card = list.current?.querySelector<HTMLElement>(`[data-thread="${CSS.escape(view.reviewFocus)}"]`);
    card?.scrollIntoView({ block: 'nearest', behavior: 'smooth' });
  }, [view.reviewFocus]);

  // Панель гаснет перед уходом: исчезновение за один кадр читается как обрыв.
  const visible = Boolean(view.reviewOpen && active?.info);
  const { mounted, leaving } = usePresence(visible, 180);

  // Окно ведёт себя как окно: фокус внутри, Escape закрывает, а после
  // закрытия фокус возвращается туда, откуда открыли. Без этого до правок
  // с клавиатуры не добраться, а Escape не работал вовсе.
  useEscape(() => view.setReviewOpen(false), mounted);
  useFocusTrap(shell, mounted);

  if (!mounted) return null;

  const done = review.threads.length - review.open;

  const startDrag = (event: React.PointerEvent) => {
    if ((event.target as HTMLElement).closest('button, input')) return;
    const rect = shell.current?.getBoundingClientRect();
    if (!rect) return;
    dragFrom.current = { x: event.clientX, y: event.clientY, place: { x: rect.left, y: rect.top } };
    (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
  };
  const moveDrag = (event: React.PointerEvent) => {
    const from = dragFrom.current;
    if (!from) return;
    const width = shell.current?.offsetWidth ?? 380;
    setPlace({
      x: Math.min(Math.max(8, from.place.x + event.clientX - from.x), window.innerWidth - width - 8),
      y: Math.min(Math.max(8, from.place.y + event.clientY - from.y), window.innerHeight - 48),
    });
  };

  return (
    <div
      ref={shell}
      role="dialog"
      aria-modal="true"
      aria-label={t('editor.review.title')}
      // Окно принимает фокус и само: иначе внутри, когда полей нет, фокус
      // некуда поставить.
      tabIndex={-1}
      style={place ? { left: place.x, top: place.y } : { right: 20, top: 150 }}
      className={clsx(
        'fixed z-40 flex max-h-[min(72vh,760px)] w-[380px] flex-col overflow-hidden rounded-xl border border-line-mid bg-sunken/97 shadow-2xl backdrop-blur',
        leaving ? 'mp-anim-fade-out' : 'mp-anim-fade',
      )}
    >
      <header
        onPointerDown={startDrag}
        onPointerMove={moveDrag}
        onPointerUp={() => (dragFrom.current = null)}
        className="flex shrink-0 cursor-move select-none items-center gap-2 border-b border-line px-3 py-2"
      >
        <MessagesSquare className="h-4 w-4 shrink-0 text-warning-fg" />
        <div className="min-w-0 flex-1">
          <h2 className="text-xs font-semibold text-primary">{t('editor.review.title')}</h2>
          <p className="text-[10px] text-muted">
            {review.threads.length === 0
              ? t('editor.review.empty.title')
              : t('editor.review.summary', { open: review.open, done })}
          </p>
        </div>
        {review.loading && <Spinner className="h-3.5 w-3.5" />}
        <Tooltip label={collapsed ? t('editor.review.expand') : t('editor.review.collapse')}>
          <button
            type="button"
            aria-label={collapsed ? t('editor.review.expand') : t('editor.review.collapse')}
            onClick={() => setCollapsed((value) => !value)}
            className="rounded p-1 text-muted transition-colors hover:bg-raised hover:text-primary"
          >
            {collapsed ? <ChevronDown className="h-4 w-4" /> : <ChevronUp className="h-4 w-4" />}
          </button>
        </Tooltip>
        <Tooltip label={t('editor.review.close.hint')}>
          <button
            type="button"
            aria-label={t('editor.close')}
            onClick={() => view.setReviewOpen(false)}
            className="rounded p-1 text-muted transition-colors hover:bg-raised hover:text-primary"
          >
            <X className="h-4 w-4" />
          </button>
        </Tooltip>
      </header>

      {!collapsed && (
        <>
          <div className="shrink-0 space-y-2 border-b border-line px-3 py-2">
            <div className="flex items-center gap-2">
              <label className="text-[10px] text-muted" htmlFor="review-author">
                {t('editor.review.signature')}
              </label>
              <input
                id="review-author"
                value={settings.reviewAuthor}
                placeholder={t('editor.review.author')}
                onChange={(event) => {
                  const next = event.target.value;
                  authorHistory.record(settings.reviewAuthor, next);
                  settings.setReviewAuthor(next);
                }}
                onKeyDown={(event) => {
                  if (undoInField(event, authorHistory, settings.reviewAuthor, settings.setReviewAuthor)) {
                    return;
                  }
                }}
                className="h-6 min-w-0 flex-1 rounded border border-line bg-base px-1.5 text-[11px] text-primary outline-none focus-visible:border-line-strong"
              />
            </div>
            <div className="flex flex-wrap items-center gap-1">
              {FILTERS.map((item) => (
                <button
                  key={item.value}
                  type="button"
                  aria-pressed={filter === item.value}
                  onClick={() => setFilter(item.value)}
                  className={clsx(
                    'rounded px-2 py-0.5 text-[11px] transition-colors',
                    filter === item.value
                      ? 'bg-panel text-primary'
                      : 'text-muted hover:text-primary',
                  )}
                >
                  {t(item.label)}
                </button>
              ))}
              <span className="flex-1" />
              {/* Ряд узкий: фильтры и действия не помещаются в одну
                  строку — действия переносятся вниз и встают вправо. Иначе
                  последние кнопки вылезают за край панели. */}
              <div className="ml-auto flex items-center gap-1">
                <Tooltip label={t('editor.review.comment.hint')}>
                  <button
                    type="button"
                    onClick={() => signal(SIGNALS.newComment)}
                    className="flex items-center gap-1 rounded border border-line-mid px-1.5 py-0.5 text-[11px] text-secondary transition-colors hover:border-warning-line hover:text-warning-fg"
                  >
                    <MessageSquarePlus className="h-3.5 w-3.5" />
                    {t('editor.review.comment')}
                  </button>
                </Tooltip>
                <Tooltip label={t('editor.review.clear.hint')}>
                  <button
                    type="button"
                    aria-label={t('editor.review.clear.aria')}
                    disabled={review.threads.length === 0}
                    onClick={(event) => {
                      const rect = event.currentTarget.getBoundingClientRect();
                      setCleanup({ x: rect.left, y: rect.bottom + 4 });
                    }}
                    className="flex items-center gap-1 rounded border border-line-mid px-1.5 py-0.5 text-[11px] text-secondary transition-colors hover:border-danger-line hover:text-danger-fg disabled:cursor-not-allowed disabled:opacity-40"
                  >
                    <Eraser className="h-3.5 w-3.5" />
                  </button>
                </Tooltip>
                <Tooltip label={t('editor.review.area.hint')}>
                  <button
                    type="button"
                    onClick={() => view.toggleEditor('review')}
                    className={clsx(
                      'flex items-center gap-1 rounded border px-1.5 py-0.5 text-[11px] transition-colors',
                      view.editorOnPage?.action === 'review'
                        ? 'border-warning-line bg-warning-soft text-warning-fg'
                        : 'border-line-mid text-secondary hover:border-warning-line hover:text-warning-fg',
                    )}
                  >
                    <Square className="h-3.5 w-3.5" />
                    {t('editor.review.area.button')}
                  </button>
                </Tooltip>
              </div>
            </div>
          </div>

          {confirmAll && (
            <div className="flex shrink-0 items-center gap-2 border-b border-danger-line bg-danger-soft px-3 py-2 text-[11px] text-danger-fg">
              <span className="flex-1">
                {t('editor.review.deleteAll.confirm', { count: review.threads.length })}
              </span>
              <button
                type="button"
                onClick={() => setConfirmAll(false)}
                className="rounded px-2 py-0.5 text-secondary hover:bg-panel"
              >
                {t('editor.cancel')}
              </button>
              <button
                type="button"
                onClick={() => {
                  setConfirmAll(false);
                  void review.clear(false);
                }}
                className="rounded bg-danger px-2 py-0.5 font-medium text-danger-on hover:bg-danger"
              >
                {t('editor.delete')}
              </button>
            </div>
          )}

          <div ref={list} className="min-h-0 flex-1 space-y-2 overflow-y-auto px-3 py-2.5">
            {shown.length === 0 ? (
              <p className="py-6 text-center text-[11px] leading-relaxed text-muted">
                {review.threads.length === 0
                  ? t('editor.review.empty.hint')
                  : filter === 'open'
                    ? t('editor.review.allDone')
                    : t('editor.review.noneDone')}
              </p>
            ) : (
              shown.map((thread, index) => (
                <div key={thread.id}>
                  {(index === 0 || shown[index - 1].page !== thread.page) && (
                    <p className="mb-1 mt-1 text-[10px] font-semibold uppercase tracking-wider text-faint">
                      {t('editor.review.page', { page: thread.page })}
                    </p>
                  )}
                  <ThreadCard thread={thread} />
                </div>
              ))
            )}
          </div>
        </>
      )}

      {cleanup && (
        <ContextMenu
          position={cleanup}
          onClose={() => setCleanup(null)}
          actions={[
            {
              id: 'clear-done',
              label: t('editor.review.clearDone.menu', { count: done }),
              icon: Check,
              disabled: done === 0,
              onSelect: () => void review.clear(true),
            },
            'separator',
            {
              id: 'clear-all',
              label: t('editor.review.clearAll.menu', { count: review.threads.length }),
              icon: Trash2,
              danger: true,
              onSelect: () => setConfirmAll(true),
            },
          ]}
        />
      )}
    </div>
  );
}

/** Одна правка: пометка, комментарий, ответы, отметка. */
function ThreadCard({ thread }: { thread: ReviewThread }) {
  const { t } = useLang();
  const view = useView();
  const review = useReview();
  const focused = view.reviewFocus === thread.id;
  const [editing, setEditing] = useState<{ id: string; text: string } | null>(null);
  const [answer, setAnswer] = useState('');
  // История набора ответа: своя отмена браузера в контролируемом поле не
  // работает.
  const answerHistory = useTextHistory();
  const [menu, setMenu] = useState<{ position: MenuPosition; actions: (MenuAction | 'separator')[] } | null>(null);
  const [busy, setBusy] = useState(false);

  const run = async (work: () => Promise<boolean>) => {
    setBusy(true);
    try {
      return await work();
    } finally {
      setBusy(false);
    }
  };

  const focus = () => {
    view.setReviewFocus(thread.id);
    view.requestScroll(thread.page);
  };

  const sendReply = async () => {
    const text = answer.trim();
    if (!text) return;
    if (await run(() => review.reply(thread, text))) setAnswer('');
  };

  const saveEdit = async () => {
    if (!editing) return;
    const text = editing.text.trim();
    if (!text) return;
    if (await run(() => review.edit(thread.page, editing.id, text))) setEditing(null);
  };

  const openMenu = (event: React.MouseEvent, id: string, text: string, root: boolean) => {
    event.preventDefault();
    event.stopPropagation();
    setMenu({
      position: { x: event.clientX, y: event.clientY },
      actions: [
        { id: 'edit', label: t('editor.text.edit'), icon: Pencil, onSelect: () => setEditing({ id, text }) },
        ...(root
          ? [
              {
                id: 'done',
                label: thread.done ? t('editor.review.reopen') : t('editor.review.markDone'),
                icon: Check,
                onSelect: () => void run(() => review.setDone(thread, !thread.done)),
              },
            ]
          : []),
        'separator' as const,
        {
          id: 'delete',
          label: root ? t('editor.review.deleteChangeWithReplies') : t('editor.review.deleteReply'),
          icon: Trash2,
          danger: true,
          hint: root ? 'Delete' : undefined,
          onSelect: () => void run(() => review.remove(thread.page, id)),
        },
      ],
    });
  };

  const stripe = thread.done ? 'var(--success)' : (thread.color ?? 'var(--warning)');

  return (
    <article
      data-thread={thread.id}
      // Правка — как ссылка: с клавиатуры она тоже достижима.
      tabIndex={0}
      onClick={focus}
      onKeyDown={(event) => {
        if (event.key !== 'Enter' && event.key !== ' ') return;
        event.preventDefault();
        focus();
      }}
      onContextMenu={(event) => openMenu(event, thread.id, thread.text, true)}
      className={clsx(
        'relative cursor-pointer rounded-lg border bg-base/70 py-2 pl-3 pr-2 transition-colors',
        focused ? 'border-warning-line' : 'border-line hover:border-line-mid',
        thread.done && 'opacity-75',
      )}
    >
      <span className="absolute inset-y-2 left-1 w-1 rounded-full" style={{ background: stripe }} />

      <div className="flex items-start gap-2">
        <div className="min-w-0 flex-1">
          {thread.quote && (
            <p className="mb-1 line-clamp-2 text-[11px] italic leading-snug text-muted">
              «{thread.quote}»
            </p>
          )}
          {editing?.id === thread.id ? (
            <InlineEditor
              value={editing.text}
              onChange={(text) => setEditing({ id: thread.id, text })}
              onSave={() => void saveEdit()}
              onCancel={() => setEditing(null)}
              busy={busy}
            />
          ) : (
            <p
              className={clsx(
                'whitespace-pre-wrap break-words text-xs leading-snug text-primary',
                thread.done && 'line-through decoration-accent',
              )}
            >
              {thread.text || <span className="text-muted">{t('editor.review.noText')}</span>}
            </p>
          )}
          <p className="mt-1 text-[10px] text-muted">
            {[thread.author, formatReviewDate(thread.modified)].filter(Boolean).join(' · ')}
            {thread.done && thread.stateAuthor && t('editor.review.doneBy', { author: thread.stateAuthor })}
          </p>
        </div>
        <div className="flex shrink-0 flex-col items-end gap-1" onClick={(event) => event.stopPropagation()}>
          <Tooltip label={thread.done ? t('editor.review.unmarkDone') : t('editor.review.markDone')}>
            <label
              className={clsx(
                'flex cursor-pointer items-center gap-1 rounded px-1 py-0.5 text-[10px] transition-colors',
                thread.done ? 'text-success-fg' : 'text-secondary hover:text-primary',
              )}
            >
              <input
                type="checkbox"
                checked={thread.done}
                disabled={busy}
                onChange={(event) => void run(() => review.setDone(thread, event.target.checked))}
                className="h-3.5 w-3.5 accent-success"
              />
              {t('editor.review.done')}
            </label>
          </Tooltip>
          <div className="flex items-center gap-0.5">
            <Tooltip label={t('editor.review.deleteChangeWithReplies.hint')}>
              <button
                type="button"
                aria-label={t('editor.review.deleteChange')}
                disabled={busy}
                onClick={() => void run(() => review.remove(thread.page, thread.id))}
                className="rounded p-0.5 text-muted transition-colors hover:bg-danger-soft hover:text-danger-fg"
              >
                <Trash2 className="h-4 w-4" />
              </button>
            </Tooltip>
            <Tooltip label={t('editor.review.actions')}>
              <button
                type="button"
                aria-label={t('editor.review.actions')}
                onClick={(event) => openMenu(event, thread.id, thread.text, true)}
                className="rounded p-0.5 text-muted transition-colors hover:bg-raised hover:text-primary"
              >
                {busy ? <Spinner className="h-3.5 w-3.5" /> : <MoreHorizontal className="h-4 w-4" />}
              </button>
            </Tooltip>
          </div>
        </div>
      </div>

      {thread.replies.length > 0 && (
        <ul className="mt-2 space-y-1.5 border-l border-line pl-2">
          {thread.replies.map((reply) => (
            <li
              key={reply.id}
              onContextMenu={(event) => openMenu(event, reply.id, reply.text, false)}
              className="group/reply relative pr-5 text-xs"
            >
              <Tooltip label={t('editor.review.deleteReply')}>
                <button
                  type="button"
                  aria-label={t('editor.review.deleteReply')}
                  disabled={busy}
                  onClick={(event) => {
                    event.stopPropagation();
                    void run(() => review.remove(thread.page, reply.id));
                  }}
                  className="absolute right-0 top-0 hidden rounded p-0.5 text-muted hover:bg-danger-soft hover:text-danger-fg group-hover/reply:block"
                >
                  <Trash2 className="h-4 w-4" />
                </button>
              </Tooltip>
              {editing?.id === reply.id ? (
                <InlineEditor
                  value={editing.text}
                  onChange={(text) => setEditing({ id: reply.id, text })}
                  onSave={() => void saveEdit()}
                  onCancel={() => setEditing(null)}
                  busy={busy}
                />
              ) : (
                <p className="whitespace-pre-wrap break-words leading-snug text-primary">{reply.text}</p>
              )}
              <p className="text-[10px] text-muted">
                {[reply.author, formatReviewDate(reply.modified)].filter(Boolean).join(' · ')}
              </p>
            </li>
          ))}
        </ul>
      )}

      {focused && (
        <div className="mt-2 flex items-end gap-1.5" onClick={(event) => event.stopPropagation()}>
          <textarea
            value={answer}
            rows={1}
            placeholder={t('editor.review.reply.placeholder')}
            onChange={(event) => {
              const next = event.target.value;
              answerHistory.record(answer, next);
              setAnswer(next);
            }}
            onKeyDown={(event) => {
              event.stopPropagation();
              // Ctrl+Z в поле отменяет набор, а не правку документа.
              if (undoInField(event, answerHistory, answer, setAnswer)) return;
              if (event.key === 'Enter' && !event.shiftKey && !isComposingEvent(event.nativeEvent)) {
                event.preventDefault();
                void sendReply();
              }
            }}
            className="min-h-[28px] flex-1 resize-y rounded border border-line bg-sunken px-1.5 py-1 text-[11px] text-primary outline-none placeholder:text-faint focus-visible:border-line-strong"
          />
          <Tooltip label={t('editor.review.reply.hint')}>
            <button
              type="button"
              aria-disabled={!answer.trim() || busy}
              onClick={() => answer.trim() && !busy && void sendReply()}
              className="rounded bg-warning px-2 py-1 text-[11px] font-medium text-warning-on transition-colors hover:bg-warning aria-disabled:cursor-not-allowed aria-disabled:bg-panel aria-disabled:text-faint"
            >
              {t('editor.review.reply.button')}
              {!answer.trim() && <span className="sr-only">{t('editor.review.reply.srOnly')}</span>}
            </button>
          </Tooltip>
        </div>
      )}

      {menu && <ContextMenu position={menu.position} actions={menu.actions} onClose={() => setMenu(null)} />}
    </article>
  );
}

function InlineEditor({
  value,
  onChange,
  onSave,
  onCancel,
  busy,
}: {
  value: string;
  onChange: (text: string) => void;
  onSave: () => void;
  onCancel: () => void;
  busy: boolean;
}) {
  const { t } = useLang();
  // История набора: своя отмена браузера в контролируемом поле не работает.
  const history = useTextHistory();
  return (
    <div className="space-y-1" onClick={(event) => event.stopPropagation()}>
      <textarea
        autoFocus
        value={value}
        rows={2}
        onChange={(event) => {
          const next = event.target.value;
          history.record(value, next);
          onChange(next);
        }}
        onKeyDown={(event) => {
          event.stopPropagation();
          // Ctrl+Z в поле отменяет набор, а не правку документа.
          if (undoInField(event, history, value, onChange)) return;
          if (event.key === 'Escape') onCancel();
          if (event.key === 'Enter' && !event.shiftKey && !isComposingEvent(event.nativeEvent)) {
            event.preventDefault();
            onSave();
          }
        }}
        className="w-full resize-y rounded border border-line-input bg-sunken px-1.5 py-1 text-xs text-primary outline-none focus-visible:border-line-strong"
      />
      <div className="flex justify-end gap-1">
        <button
          type="button"
          onClick={onCancel}
          className="rounded px-2 py-0.5 text-[11px] text-secondary hover:bg-panel"
        >
          {t('editor.cancel')}
        </button>
        <button
          type="button"
          aria-disabled={!value.trim() || busy}
          onClick={() => value.trim() && !busy && onSave()}
          className="rounded bg-accent-fill px-2 py-0.5 text-[11px] text-accent-fg hover:bg-accent-fill-hover aria-disabled:cursor-not-allowed aria-disabled:bg-panel aria-disabled:text-faint"
        >
          {t('editor.save')}
          {!value.trim() && <span className="sr-only">{t('editor.review.save.srOnly')}</span>}
        </button>
      </div>
    </div>
  );
}
