/**
 * Карточка страницы в органайзере: миниатюра, номер, бейджи и быстрые действия.
 *
 * Карточка — перетаскиваемый элемент `@dnd-kit/sortable`. Перетаскивается она
 * целиком, а кнопки внутри перенос не начинают: `pointerdown` на них гасится,
 * чтобы действие не превратилось в перетаскивание.
 */

import clsx from 'clsx';
import { Check, Plus, RotateCcw, RotateCw, Search, Trash2, type LucideIcon } from 'lucide-react';
import { memo, useState } from 'react';
import { useSortable } from '@dnd-kit/sortable';
import { CSS } from '@dnd-kit/utilities';

import { thumbnailUrl } from '../../api/pages';
import type { PageGeometry } from '../../api/types';
import { SwapImage } from '../SwapImage';
import { Tooltip } from '../ui';
import { thumbHeight, thumbSide, type PageMeta } from './model';
import { useLang } from '../../lang/react';

/**
 * Событие выбора страницы.
 *
 * Отдельный тип вместо `React.MouseEvent`: карточку можно выбрать и с
 * клавиатуры, а клавиша — не мышь. Нужны только модификаторы: по ним выбор
 * идёт в набор, по диапазону или целиком.
 */
export interface PagePick {
  ctrlKey: boolean;
  metaKey: boolean;
  shiftKey: boolean;
}

export interface PageCardProps {
  /** Текущий номер страницы, начиная с единицы. */
  page: number;
  meta: PageMeta | undefined;
  geometry: PageGeometry | undefined;
  /** Пропуск к документу для протокола `pdfpage://`. */
  token: string;
  /** Документ, которому принадлежит картинка: смена убирает прежнюю. */
  documentKey: string;
  /** Ширина карточки на экране. */
  width: number;
  pixelRatio: number;
  selected: boolean;
  /** Карточка входит в переносимый блок. */
  dimmed: boolean;
  /** Идёт перенос: точечная вставка на это время прячется. */
  dragging: boolean;
  /** Последняя страница документа: у неё есть щель «после». */
  isLast: boolean;
  onClick: (page: number, event: PagePick) => void;
  onDoubleClick: (page: number) => void;
  onToggle: (page: number) => void;
  onRotate: (page: number, angle: number) => void;
  onPreview: (page: number) => void;
  onDelete: (page: number) => void;
  /** Точечная вставка: `after` — страница, за которой встанет новая. */
  onInsert: (after: number, event: React.MouseEvent<HTMLButtonElement>) => void;
}

/** Кнопка внутри карточки: нажатие не должно начинать перенос. */
const stop = (event: React.PointerEvent) => event.stopPropagation();

function CardAction({
  icon: Icon,
  label,
  onClick,
  danger,
}: {
  icon: LucideIcon;
  label: string;
  onClick: () => void;
  danger?: boolean;
}) {
  return (
    <Tooltip label={label} side="bottom">
      <button
        type="button"
        aria-label={label}
        onPointerDown={stop}
        onClick={onClick}
        className={clsx(
          'flex h-6 w-6 items-center justify-center rounded transition-colors',
          danger
            ? 'text-danger-fg hover:bg-danger-soft'
            : 'text-secondary hover:bg-raised hover:text-primary',
        )}
      >
        <Icon className="h-3.5 w-3.5" />
      </button>
    </Tooltip>
  );
}

/**
 * Щель между карточками: тонкая полоска с круглой кнопкой «+».
 *
 * Полоса занимает ровно промежуток между карточками и появляется, только когда
 * курсор наведён на этот промежуток, — вставка «ровно сюда» не требует
 * перетаскивать страницу из конца списка.
 */
function InsertZone({
  side,
  onInsert,
}: {
  side: 'before' | 'after';
  onInsert: (event: React.MouseEvent<HTMLButtonElement>) => void;
}) {
   const { t } = useLang();
  const [hover, setHover] = useState(false);
  return (
    <div
      className={clsx(
        'absolute inset-y-0 z-20 flex w-4 items-center justify-center',
        side === 'before' ? '-left-4' : '-right-4',
      )}
      onPointerEnter={() => setHover(true)}
      onPointerLeave={() => setHover(false)}
    >
      {hover && (
        <>
          <span
            aria-hidden
            className="absolute inset-y-2 w-0.5 rounded-full bg-accent shadow-[0_0_0_1px_rgba(96,165,250,0.35)]"
          />
          <button
            type="button"
            aria-label={t('viewer.organizer.insertHere')}
            onPointerDown={stop}
            onClick={onInsert}
            className="relative flex h-6 w-6 items-center justify-center rounded-full border border-accent-strong bg-base text-accent-soft-fg shadow-md"
          >
            <Plus className="h-3.5 w-3.5" />
          </button>
        </>
      )}
    </div>
  );
}

export const PageCard = memo(function PageCard({
  page,
  meta,
  geometry,
  token,
  documentKey,
  width,
  pixelRatio,
  selected,
  dimmed,
  dragging,
  isLast,
  onClick,
  onDoubleClick,
  onToggle,
  onRotate,
  onPreview,
  onDelete,
  onInsert,
}: PageCardProps) {
   const { t } = useLang();
  const { attributes, listeners, setNodeRef, transform, transition } = useSortable({
    id: page,
    // `roleDescription` — ключ самой библиотеки: она сама ставит из него
    // `aria-roledescription` в разметку (`@dnd-kit/core`), так что в DOM он
    // попадает как положено.
    //
    // Карточка в порядке обхода: с клавиатуры до страниц иначе не добраться.
    // Перенос с клавиатуры не появился — датчик там только мышиный, — и
    // пробел уходит на выбор страницы.
    attributes: { role: 'group', roleDescription: t('ui.page.one'), tabIndex: 0 },
  });
  const height = thumbHeight(geometry, width);
  const moved = meta?.origin != null && meta.origin !== page;
  const rotation = meta?.rotation ?? 0;

  return (
    <div
      ref={setNodeRef}
      data-page={page}
      style={{ width, transform: CSS.Translate.toString(transform), transition }}
      // Наведённая карточка поднимается над соседними: подсказки её кнопок
      // выходят за её край, и сосед справа иначе нарисовался бы поверх.
      className={clsx('relative shrink-0 hover:z-30', dimmed && 'opacity-40')}
    >
      {!dragging && <InsertZone side="before" onInsert={(event) => onInsert(page - 1, event)} />}

      <div
        {...attributes}
        {...(listeners ?? {})}
        onClick={(event) => onClick(page, event)}
        onKeyDown={(event) => {
          // Пробел и Enter выбирают страницу — как щелчок мышью.
          if (event.key !== ' ' && event.key !== 'Enter') return;
          event.preventDefault();
          onClick(page, { ctrlKey: false, metaKey: false, shiftKey: false });
        }}
        onDoubleClick={() => onDoubleClick(page)}
        // Родное перетаскивание картинки оборвало бы жест через `pointercancel`.
        onDragStart={(event) => event.preventDefault()}
        className={clsx(
          'group relative block w-full cursor-grab rounded-lg border-2 bg-white transition-colors active:cursor-grabbing',
          selected
            ? 'border-accent-line ring-2 ring-accent/60'
            : 'border-line hover:border-line-strong',
        )}
      >
        <div className="relative overflow-hidden rounded-[6px] bg-white" style={{ height }}>
          <SwapImage
            src={thumbnailUrl(token, page, thumbSide(geometry, width, pixelRatio))}
            alt={t('viewer.pageNumber', { n: page })}
            documentKey={documentKey}
          />
        </div>

        {/* Чекбокс: виден при наведении или когда страница выбрана. */}
        <button
          type="button"
          aria-label={selected ? t('viewer.organizer.deselectPage', { page: page }) : t('viewer.organizer.selectPage', { page: page })}
          aria-pressed={selected}
          onPointerDown={stop}
          onClick={() => onToggle(page)}
          className={clsx(
            'absolute left-1.5 top-1.5 z-10 flex h-5 w-5 items-center justify-center rounded border transition-opacity',
            selected
              ? 'border-accent-fill bg-accent-fill text-accent-fg'
              : 'border-line-strong bg-base/90 text-transparent opacity-0 group-hover:opacity-100',
          )}
        >
          <Check className="h-3.5 w-3.5" />
        </button>

        {/* Быстрые действия — вверху карточки, только при наведении. */}
        <div className="absolute right-1.5 top-1.5 z-10 flex items-center gap-0.5 rounded-md border border-line bg-base/95 p-0.5 opacity-0 shadow transition-opacity group-hover:opacity-100">
          <CardAction icon={RotateCcw} label={t('viewer.rotateLeft')} onClick={() => onRotate(page, -90)} />
          <CardAction icon={RotateCw} label={t('viewer.rotateRight')} onClick={() => onRotate(page, 90)} />
          <CardAction icon={Search} label={t('shell.statusBar.zoomIn')} onClick={() => onPreview(page)} />
          <CardAction icon={Trash2} label={t('viewer.organizer.deletePage')} danger onClick={() => onDelete(page)} />
        </div>
      </div>

      {/* Номер и бейджи истории: где страница стояла и как повёрнута. */}
      <div className="mt-1 flex h-[18px] items-center justify-center gap-1.5 text-[11px] tabular-nums">
        <span className={clsx(selected ? 'font-semibold text-accent-soft-fg' : 'text-muted')}>{page}</span>
        {moved && (
          <span
            className="rounded bg-raised px-1 text-[10px] text-faint"
            title={t('viewer.organizer.wasNumber', { origin: meta?.origin ?? 0 })}
          >
            {t('viewer.organizer.wasNumberShort')}{meta?.origin}
          </span>
        )}
        {rotation !== 0 && (
          <span className="rounded bg-raised px-1 text-[10px] text-faint" title={t('viewer.organizer.rotatedHere')}>
            ↻ {rotation}°
          </span>
        )}
        {meta?.inserted && (
          <span
            className="rounded bg-raised px-1 text-[10px] text-faint"
            title={
              meta.inserted === 'blank'
                ? t('viewer.organizer.blankInsertedHere')
                : t('viewer.organizer.pageFromAnotherFile')
            }
          >
            {t('viewer.organizer.inserted')}</span>
        )}
      </div>

      {isLast && !dragging && (
        <InsertZone side="after" onInsert={(event) => onInsert(page, event)} />
      )}
    </div>
  );
});
