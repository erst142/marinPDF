/**
 * Превью цели: «Table 4», «Figure 2», «[128]» — фрагмент той страницы,
 * где стоит сама цель.
 *
 * ## Зачем
 *
 * В гайдлайнах текст ссылается на таблицы и рисунки десятки раз, а цели
 * живут на других страницах. Обычный переход уводит далеко и теряет
 * контекст: человек возвращается назад и ищет, где остановился. Превью
 * показывает саму цель рядом с текстом, из которого на него сослались.
 *
 * ## Что внутри
 *
 * * **Сам рисунок.** Для рисунка показывается именно картинка, а не полоса
 *   текста вокруг неё: в колонке статьи рисунок занимает одну-две строки
 *   высоты, и в полосе он — точка. Ядро находит рамку рисунка по объектам
 *   страницы и привязывает её к подписи.
 * * **Полоса таблицы.** Таблица набрана текстом, картинки у неё нет, поэтому
 *   показывается полоса от заголовка до конца блока — она читаема.
 * * **Заголовок цели.** Под кадром — то, что напечатано под рисунком: по
 *   одному номеру «Рисунок 2» не сказать, что это за рисунок.
 * * **Масштаб.** Ctrl+колесо увеличивает кадр, его можно прокручивать:
 *   схема может быть мельче подписи, а читать её нужно вблизи.
 *
 * ## Когда фрагмента нет
 *
 * Если в файле нет ни ссылки на цель, ни её заголовка — показать нечего.
 * Тогда карточка объясняет это и оставляет кнопку перехода на страницу,
 * известную по ссылке.
 */

import { useEffect, useRef, useState } from 'react';
import { ArrowRight, BookMarked, FileText, Image, Quote, Table2 } from 'lucide-react';


import { fetchTextLayer, regionUrl } from '../api/pages';
import type { HeadingBox, MentionBox } from '../api/types';
import { useLang } from '../lang/react';
import { FloatingCard, type MenuPosition } from './ContextMenu';
import { Spinner } from './ui';

/** Значок по виду цели. */
function Icon({ kind }: { kind: MentionBox['kind'] }) {
  if (kind === 'table') return <Table2 className="h-3.5 w-3.5 text-accent-soft-fg" />;
  if (kind === 'figure') return <Image className="h-3.5 w-3.5 text-accent-soft-fg" />;
  if (kind === 'section') return <FileText className="h-3.5 w-3.5 text-accent-soft-fg" />;
  if (kind === 'appendix') return <BookMarked className="h-3.5 w-3.5 text-accent-soft-fg" />;
  return <Quote className="h-3.5 w-3.5 text-accent-soft-fg" />;
}

/**
 * Рамка кадра: сам рисунок, если ядро его нашёл, — иначе полоса блока.
 *
 * Полоса идёт от заголовка до конца блока и по ширине полосы, в которой цель
 * стоит. Слишком высокий фрагмент бесполезен: в окне его всё равно не видно
 * целиком, а картинка отдаётся целиком.
 */
function regionOf(heading: HeadingBox) {
  const image = heading.image;
  if (image && image.width > 1 && image.height > 1) {
    // Запас в два пункта: рамка рисунка идёт по самому растру, а подпись и
    // линия вокруг — уже не часть рисунка.
    return {
      x: Math.max(0, image.left - 2),
      y: Math.max(0, image.top - 2),
      width: image.width + 4,
      height: image.height + 4,
    };
  }
  const top = Math.max(0, heading.top - 4);
  const bottom = Math.max(top + 24, heading.blockBottom + 4);
  return {
    x: Math.max(0, heading.bandLeft),
    y: top,
    width: Math.max(24, heading.bandRight - heading.bandLeft),
    height: Math.min(bottom - top, 900),
  };
}

export function CrossrefPreview({
  mention,
  headings,
  busy,
  token,
  position,
  onClose,
  onJump,
}: {
  mention: MentionBox;
  /** Цели документа: заголовки таблиц, рисунков и приложений. */
  headings: HeadingBox[];
  /** Ядро ещё ищет цели в документе. */
  busy: boolean;
  /** Пропуск к картинкам страниц. */
  token: string;
  position: MenuPosition;
  onClose: () => void;
  onJump: (page: number) => void;
}) {
   const { t } = useLang();
  const heading = headings.find(
    (item) => item.kind === mention.kind && item.number === mention.number,
  );
  const targetPage = heading?.page ?? mention.targetPage ?? null;
  const region = heading ? regionOf(heading) : null;

  // Масштаб кадра: Ctrl+колесо, как в PDF Scholar. Один — кадр вписан целиком,
  // дальше картинка крупнее и прокручивается.
  const [zoom, setZoom] = useState(1);
  const frameRef = useRef<HTMLDivElement | null>(null);
  useEffect(() => {
    const frame = frameRef.current;
    if (!frame) return;
    // React вешает `wheel` пассивным, и `preventDefault` в обработчике не
    // срабатывает: страница прокрутится вместо масштаба. Поэтому слушатель
    // добавляем сами и снимаем его же.
    const onWheel = (event: WheelEvent) => {
      if (!event.ctrlKey) return;
      event.preventDefault();
      setZoom((value) => {
        const next = value + (event.deltaY < 0 ? 0.25 : -0.25);
        return Math.min(4, Math.max(0.5, next));
      });
    };
    frame.addEventListener('wheel', onWheel, { passive: false });
    return () => frame.removeEventListener('wheel', onWheel);
  }, []);

  // Заголовка цели в тексте может не оказаться: у рисунка подпись бывает
  // частью картинки, и в тексте её нет. Тогда показываем страницу целиком —
  // она всё равно нужна, чтобы показать, куда ведёт ссылка.
  const [pageSize, setPageSize] = useState<{ width: number; height: number } | null>(null);
  useEffect(() => {
    if (region || targetPage === null) return;
    let cancelled = false;
    fetchTextLayer(token, targetPage)
      .then((layer) => {
        if (!cancelled) setPageSize({ width: layer.widthPt, height: layer.heightPt });
      })
      .catch(() => {
        // Страницу не прочитать — покажем то, что есть.
      });
    return () => {
      cancelled = true;
    };
  }, [region, targetPage, token]);

  const wholePage =
    !region && targetPage !== null && pageSize
      ? { x: 0, y: 0, width: pageSize.width, height: pageSize.height }
      : null;
  const shot = region ?? wholePage;

  // Подпись цели: то, что напечатано под рисунком. Если ядро не нашло
  // заголовка, показываем название из упоминания — «Рисунок 2».
  const caption = heading?.title?.trim() || mention.label;

  return (
    <FloatingCard position={position} onClose={onClose} width={420}>
      <div className="flex items-center gap-2 border-b border-line px-3 py-2">
        <Icon kind={mention.kind} />
        <span className="text-[12px] font-semibold text-primary">{mention.label}</span>
        {targetPage !== null && (
          <span className="ml-auto text-[11px] text-muted">{t('dialogs.crossref.page', { page: targetPage })}</span>
        )}
      </div>

      <div
        ref={frameRef}
        className="flex h-[340px] items-center justify-center overflow-auto bg-sunken p-2"
      >
        {shot && targetPage !== null ? (
          <img
            src={regionUrl(token, targetPage, shot)}
            alt={t('dialogs.crossref.mentionAlt', { label: mention.label, page: targetPage })}
            style={zoom === 1 ? undefined : { width: `${zoom * 100}%`, height: 'auto' }}
            className={
              zoom === 1
                ? 'block max-h-full max-w-full rounded border border-line-mid bg-white object-contain'
                : 'block rounded border border-line-mid bg-white'
            }
          />
        ) : busy ? (
          <div className="flex items-center justify-center gap-2 px-3 text-[11px] text-muted">
            <Spinner />
            {t('dialogs.crossref.searching')}</div>
        ) : (
          <div className="px-3 text-center text-[11px] text-muted">
            {t('dialogs.crossref.failed')}</div>
        )}
      </div>

      {caption && (
        <div className="border-t border-line px-3 py-2 text-[11px] leading-snug text-primary">
          {caption}
        </div>
      )}

      <div className="flex items-center justify-end gap-2 border-t border-line px-3 py-2">
        {targetPage !== null && (
          <button
            type="button"
            onClick={() => {
              onJump(targetPage);
              onClose();
            }}
            className="flex cursor-pointer items-center gap-1 rounded border border-line-mid px-2 py-1 text-[11px] text-primary hover:bg-sunken"
          >
            <ArrowRight className="h-3 w-3" />
            {t('dialogs.crossref.goToPage', { page: targetPage })}
          </button>
        )}
      </div>
    </FloatingCard>
  );
}
