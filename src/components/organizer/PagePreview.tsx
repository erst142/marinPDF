/**
 * Крупный предпросмотр страницы — «лупа» органайзера.
 *
 * Лист показывается в высоком разрешении, чтобы можно было прочитать мелкий
 * текст, и вписан в окно целиком: размер рамки считается по пропорциям
 * страницы, поэтому картинка не растягивается.
 */

import { ChevronLeft, ChevronRight, RotateCcw, RotateCw, X } from 'lucide-react';
import { useEffect, useLayoutEffect, useRef, useState } from 'react';

import { pageUrl } from '../../api/pages';
import type { PageGeometry } from '../../api/types';
import { pushModal } from '../../app/modals';
import { SwapImage } from '../SwapImage';
import { IconButton, useEscape, useFocusTrap } from '../ui';
import { useLang } from '../../lang/react';

/** Разрешение предпросмотра: лист A4 выходит примерно в 1400 точек в высоту. */
const PREVIEW_DPI = 170;

export interface PagePreviewProps {
  token: string;
  documentKey: string;
  /** Номер показанной страницы, начиная с единицы. */
  page: number;
  total: number;
  geometry: PageGeometry | undefined;
  onClose: () => void;
  onNavigate: (page: number) => void;
  onRotate: (angle: number) => void;
}

export function PagePreview({
  token,
  documentKey,
  page,
  total,
  geometry,
  onClose,
  onNavigate,
  onRotate,
}: PagePreviewProps) {
   const { t } = useLang();
  const stage = useRef<HTMLDivElement>(null);
  const card = useRef<HTMLDivElement>(null);
  // Лупа — окно поверх органайзера: держит фокус внутри и закрывается по Escape.
  useFocusTrap(card);
  useEscape(onClose);
  // Предпросмотр на экране: жест масштаба не должен уходить в документ за ним.
  // Своего масштаба у предпросмотра нет, поэтому жест гасится.
  useEffect(() => pushModal('organizer-preview'), []);
  const [size, setSize] = useState({ width: 0, height: 0 });

  useLayoutEffect(() => {
    const element = stage.current;
    if (!element) return;
    const measure = () => setSize({ width: element.clientWidth, height: element.clientHeight });
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, []);

  const ratio = geometry ? geometry.widthPt / geometry.heightPt : 595 / 842;
  const width = Math.max(0, Math.min(size.width, size.height * ratio));
  const height = width / ratio;
  const onBackdrop = (event: React.PointerEvent<HTMLDivElement>) => {
    if (event.target === event.currentTarget) onClose();
  };
  const dark = 'text-white/80 hover:bg-white/15 hover:text-white';

  return (
    <div
      ref={card}
      role="dialog"
      aria-modal="true"
      aria-label={t('viewer.organizer.previewOf', { page: page, total: total })}
      tabIndex={-1}
      className="fixed inset-0 z-50 flex flex-col bg-black/85 backdrop-blur-sm"
      onPointerDown={onBackdrop}
    >
      <div className="flex shrink-0 items-center gap-2 px-4 py-2 text-white">
        <span className="text-sm font-semibold tabular-nums">
          {t('viewer.organizer.pageOf', { page: page, total: total })}
        </span>
        <span className="flex-1" />
        <IconButton
          icon={<RotateCcw className="h-4 w-4" />}
          label={t('viewer.rotateLeft')}
          onClick={() => onRotate(-90)}
          className={dark}
        />
        <IconButton
          icon={<RotateCw className="h-4 w-4" />}
          label={t('viewer.rotateRight')}
          onClick={() => onRotate(90)}
          className={dark}
        />
        <IconButton
          icon={<X className="h-4 w-4" />}
          label={t('viewer.organizer.closeEsc')}
          onClick={onClose}
          className={dark}
        />
      </div>

      <div
        ref={stage}
        className="relative flex min-h-0 flex-1 items-center justify-center p-4"
        onPointerDown={onBackdrop}
      >
        <div className="relative bg-white shadow-2xl" style={{ width, height }}>
          {width > 0 && (
            <SwapImage
              src={pageUrl(token, page, PREVIEW_DPI)}
              alt={t('viewer.pageNumber', { n: page })}
              documentKey={documentKey}
            />
          )}
        </div>
      </div>

      <div className="flex shrink-0 items-center justify-center gap-3 px-4 py-3">
        <button
          type="button"
          disabled={page <= 1}
          onClick={() => onNavigate(page - 1)}
          className="flex items-center gap-1.5 rounded-lg border border-white/25 px-3 py-1.5 text-xs text-white transition-colors hover:bg-white/15 disabled:cursor-not-allowed disabled:opacity-40"
        >
          <ChevronLeft className="h-3.5 w-3.5" />
          {t('viewer.organizer.previous')}</button>
        <button
          type="button"
          disabled={page >= total}
          onClick={() => onNavigate(page + 1)}
          className="flex items-center gap-1.5 rounded-lg border border-white/25 px-3 py-1.5 text-xs text-white transition-colors hover:bg-white/15 disabled:cursor-not-allowed disabled:opacity-40"
        >
          {t('viewer.organizer.next')}<ChevronRight className="h-3.5 w-3.5" />
        </button>
      </div>
    </div>
  );
}
