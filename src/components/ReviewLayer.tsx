/**
 * Примечания на листе: значок у каждой правки и поле нового примечания.
 *
 * Саму пометку — жёлтый маркер или рамку — рисует PDFium вместе со
 * страницей: она аннотация в файле, со своим внешним видом. Здесь поверх
 * ложится только значок-«облачко» у правого верхнего угла пометки. Ловить
 * мышь всей пометкой нельзя: под ней текст, и его перестало бы быть можно
 * выделить.
 *
 * Поле нового примечания встаёт под выделенным текстом или обведённой
 * областью — там, куда смотрят, а не в окне сбоку.
 */

import clsx from 'clsx';
import { Check, MessageSquare, Trash2 } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';

import type { ReviewThread } from '../api/types';
import { useReview } from '../app/review';
import { undoInField, useTextHistory } from '../app/textundo';
import { useView } from '../app/view';
import { useLang } from '../lang/react';
import { ContextMenu, type MenuAction, type MenuPosition } from './ContextMenu';
import { Button, isComposingEvent } from './ui';
import type { SheetBox } from './NoteComposer';

export function ReviewLayer({ boxes, scale, from, to }: { boxes: SheetBox[]; scale: number; from: number; to: number }) {
  const { t } = useLang();
  const view = useView();
  const review = useReview();
  const [menu, setMenu] = useState<{ position: MenuPosition; actions: (MenuAction | 'separator')[] } | null>(null);

  const visible = review.threads.filter((thread) => thread.page >= from && thread.page <= to && thread.rects.length > 0);
  const focused = review.threads.find((thread) => thread.id === view.reviewFocus) ?? null;

  const place = (page: number) => boxes.find((box) => box.number === page) ?? null;

  const open = (thread: ReviewThread) => {
    view.setReviewOpen(true);
    view.setReviewFocus(thread.id);
  };

  const threadMenu = (event: React.MouseEvent, thread: ReviewThread) => {
    event.preventDefault();
    event.stopPropagation();
    setMenu({
      position: { x: event.clientX, y: event.clientY },
      actions: [
        { id: 'open', label: t('editor.review.openInPanel'), icon: MessageSquare, onSelect: () => open(thread) },
        {
          id: 'done',
          label: thread.done ? t('editor.review.reopen') : t('editor.review.markDone'),
          icon: Check,
          onSelect: () => void review.setDone(thread, !thread.done),
        },
        'separator',
        {
          id: 'delete',
          label: t('editor.review.deleteChange'),
          icon: Trash2,
          danger: true,
          hint: 'Delete',
          onSelect: () => void review.remove(thread.page, thread.id),
        },
      ],
    });
  };

  return (
    <>
      {/* Рамка выбранной правки — чтобы найти её на листе глазами. */}
      {focused &&
        focused.page >= from &&
        focused.page <= to &&
        focused.rects.map((rect, index) => {
          const box = place(focused.page);
          if (!box) return null;
          return (
            <div
              key={`focus-${index}`}
              className="pointer-events-none absolute z-20 rounded-[2px] outline outline-2 outline-offset-1 outline-warning/90"
              style={{
                left: box.left + rect.left * scale,
                top: box.top + rect.top * scale,
                width: rect.width * scale,
                height: rect.height * scale,
              }}
            />
          );
        })}

      {visible.map((thread) => {
        const box = place(thread.page);
        if (!box) return null;
        // Значок — у правого верхнего угла самой правой рамки первой строки.
        const first = thread.rects[0];
        const right = Math.max(...thread.rects.filter((r) => Math.abs(r.top - first.top) < 2).map((r) => r.left + r.width));
        return (
          <button
            key={thread.id}
            type="button"
            title={`${thread.author ?? t('editor.review.comment')}: ${thread.text}`}
            onPointerDown={(event) => event.stopPropagation()}
            onClick={(event) => {
              event.stopPropagation();
              open(thread);
            }}
            onContextMenu={(event) => threadMenu(event, thread)}
            className={clsx(
              'absolute z-30 flex h-5 min-w-5 -translate-y-1/2 items-center justify-center gap-0.5 rounded-full border px-1 text-[9px] font-semibold shadow-md transition-transform hover:scale-110',
              thread.done
                ? 'border-success-line bg-success text-success-on'
                : 'border-warning-line bg-warning text-warning-on',
              view.reviewFocus === thread.id && 'ring-2 ring-white',
            )}
            style={{ left: box.left + right * scale + 4, top: box.top + first.top * scale }}
          >
            {thread.done ? <Check className="h-3.5 w-3.5" /> : <MessageSquare className="h-3.5 w-3.5" />}
            {thread.replies.length > 0 && <span>{thread.replies.length}</span>}
          </button>
        );
      })}

      {view.reviewDraft && <DraftComposer boxes={boxes} scale={scale} />}

      {menu && <ContextMenu position={menu.position} actions={menu.actions} onClose={() => setMenu(null)} />}
    </>
  );
}

/** Поле нового примечания под пометкой. */
function DraftComposer({ boxes, scale }: { boxes: SheetBox[]; scale: number }) {
  const { t } = useLang();
  const view = useView();
  const review = useReview();
  const draft = view.reviewDraft;
  const [text, setText] = useState('');
  // История набора: своя отмена браузера в контролируемом поле не работает.
  const history = useTextHistory();
  const [busy, setBusy] = useState(false);
  const field = useRef<HTMLTextAreaElement>(null);
  const shell = useRef<HTMLDivElement>(null);

  useEffect(() => {
    setText('');
    field.current?.focus();
  }, [draft]);

  // Щелчок мимо — отмена, если ничего не набрано. Набранное не теряем:
  // случайный щелчок по листу не должен стирать абзац комментария.
  useEffect(() => {
    const onDown = (event: PointerEvent) => {
      if (shell.current?.contains(event.target as Node)) return;
      if (!field.current?.value.trim()) view.setReviewDraft(null);
    };
    window.addEventListener('pointerdown', onDown, true);
    return () => window.removeEventListener('pointerdown', onDown, true);
  }, [view]);

  if (!draft) return null;
  const box = boxes.find((item) => item.number === draft.page);
  if (!box) return null;
  const bottom = Math.max(...draft.rects.map((r) => r.top + r.height));
  const left = Math.min(...draft.rects.map((r) => r.left));

  const submit = async () => {
    const comment = text.trim();
    if (!comment || busy) return;
    setBusy(true);
    try {
      const done = await review.add({ page: draft.page, kind: draft.kind, rects: draft.rects, text: comment });
      if (done) view.setReviewDraft(null);
    } finally {
      setBusy(false);
    }
  };

  return (
    <>
      {draft.rects.map((rect, index) => (
        <div
          key={index}
          className={clsx(
            'pointer-events-none absolute z-20',
            // Черновик примечания жёлтый, как и само примечание: человек
            // должен видеть на листе то же, что увидит в файле.
            draft.kind === 'text' ? 'bg-warning/40' : 'border-2 border-dashed border-warning',
          )}
          style={{
            left: box.left + rect.left * scale,
            top: box.top + rect.top * scale,
            width: rect.width * scale,
            height: rect.height * scale,
          }}
        />
      ))}
      <div
        ref={shell}
        onPointerDown={(event) => event.stopPropagation()}
        className="mp-anim-fade absolute z-40 w-72 rounded-xl border border-warning-line bg-sunken/95 p-2 shadow-2xl backdrop-blur"
        style={{ left: box.left + left * scale, top: box.top + bottom * scale + 8 }}
      >
        <p className="mb-1 flex items-center gap-1 text-[10px] font-semibold uppercase tracking-wider text-warning-fg">
          <MessageSquare className="h-3.5 w-3.5" /> {t('editor.review.newComment', { author: review.author })}
        </p>
        {draft.quote && (
          <p className="mb-1 line-clamp-2 text-[11px] italic text-muted">«{draft.quote}»</p>
        )}
        <textarea
          ref={field}
          value={text}
          rows={3}
          placeholder={t('editor.review.draft.placeholder')}
          onChange={(event) => {
            const next = event.target.value;
            history.record(text, next);
            setText(next);
          }}
          onKeyDown={(event) => {
            event.stopPropagation();
            // Ctrl+Z в поле отменяет набор, а не правку документа.
            if (undoInField(event, history, text, setText)) return;
            if (event.key === 'Escape') view.setReviewDraft(null);
            if (event.key === 'Enter' && !event.shiftKey && !isComposingEvent(event.nativeEvent)) {
              event.preventDefault();
              void submit();
            }
          }}
          className="w-full resize-y rounded border border-line-input bg-base px-1.5 py-1 text-xs text-primary outline-none placeholder:text-faint focus-visible:border-warning-line"
        />
        <div className="mt-1 flex items-center justify-between">
          <span className="text-[10px] text-faint">{t('editor.review.draft.hint')}</span>
          <div className="flex gap-1">
            <button
              type="button"
              onClick={() => view.setReviewDraft(null)}
              className="rounded px-2 py-0.5 text-[11px] text-secondary hover:bg-panel"
            >
              {t('editor.cancel')}
            </button>
            {/* Главная кнопка — акцентная: прежняя, цвета предупреждения, с
                тёмным текстом и без реакции на наведение, читалась как
                заблокированная, хотя работала. */}
            <Button
              variant="primary"
              disabled={!text.trim() || busy}
              disabledReason={t('editor.review.draft.disabled')}
              onClick={() => void submit()}
              className="px-2.5 py-1 text-[11px]"
            >
              {t('editor.review.add')}
            </Button>
          </div>
        </div>
      </div>
    </>
  );
}
