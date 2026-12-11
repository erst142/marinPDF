/**
 * Трансформация картинки на листе: рамка с ручками, как у рисунка в Word.
 *
 * * **угловая ручка** меняет размер с сохранением пропорций; с Shift или в
 *   режиме «свободная трансформация» — без;
 * * **боковая** тянет одну сторону;
 * * **ручка над рамкой** поворачивает вокруг середины, с Shift — шагом 15°;
 * * **тело рамки** переносит картинку.
 *
 * Во время жеста меняется только то, что нарисовано здесь; в ядро правка
 * уходит одним вызовом по отпусканию кнопки (см. «Грабли» про тяжёлую
 * операцию на движении мыши). Рамка повёрнута так же, как картинка: стороны
 * у неё — стороны картинки, а не охватывающего прямоугольника.
 *
 * Координаты — пункты от левого верхнего угла видимой страницы, ось Y вниз,
 * как везде в интерфейсе. Поворот — по часовой стрелке, как у CSS `rotate`:
 * так ядро и считает его (`editor::image::ImageShape`).
 */

import clsx from 'clsx';
import { useEffect, useMemo, useRef, useState } from 'react';

import { useLang } from '../lang/react';

import * as api from '../api/client';
import type { ImageShape } from '../api/types';
import { FloatingCard, type MenuPosition } from './ContextMenu';
import type { SheetBox } from './NoteComposer';
import { isComposingEvent } from './ui';

/** Ручка: где на рамке, в долях полусторон, −1…1 по каждой оси. */
type Grip = { kind: 'resize'; hx: -1 | 0 | 1; hy: -1 | 0 | 1 } | { kind: 'rotate' } | { kind: 'move' };

const GRIPS: { hx: -1 | 0 | 1; hy: -1 | 0 | 1; cursor: string }[] = [
  { hx: -1, hy: -1, cursor: 'nwse-resize' },
  { hx: 0, hy: -1, cursor: 'ns-resize' },
  { hx: 1, hy: -1, cursor: 'nesw-resize' },
  { hx: 1, hy: 0, cursor: 'ew-resize' },
  { hx: 1, hy: 1, cursor: 'nwse-resize' },
  { hx: 0, hy: 1, cursor: 'ns-resize' },
  { hx: -1, hy: 1, cursor: 'nesw-resize' },
  { hx: -1, hy: 0, cursor: 'ew-resize' },
];

/** Размер системного курсора в точках; пока у ядра не спросили — обычный. */
let systemCursorSize = 32;
let cursorSizeAsked = false;

/**
 * Сторона стрелки в точках экрана.
 *
 * Системный курсор Windows задан в физических точках (`CursorBaseSize`),
 * а картинка курсора в браузере — в точках CSS, поэтому размер делим на
 * `devicePixelRatio`. Chromium не рисует курсоры больше 128 точек, а меньше
 * 16 стрелка теряется на листе.
 */
function cursorSide(): number {
  const ratio = typeof window === 'undefined' ? 1 : window.devicePixelRatio || 1;
  return Math.max(16, Math.min(128, Math.round(systemCursorSize / ratio)));
}

/**
 * Спрашивает у ядра размер системного курсора — один раз на приложение.
 *
 * Возвращает сторону стрелки: она меняется, когда приходит ответ, и рамка
 * перерисовывает курсоры ручек.
 */
export function useSystemCursorSize(): number {
  const [side, setSide] = useState(cursorSide);
  useEffect(() => {
    if (cursorSizeAsked) {
      setSide(cursorSide());
      return;
    }
    cursorSizeAsked = true;
    api
      .systemCursorSize()
      .then((size) => {
        if (size > 0) {
          systemCursorSize = size;
          setSide(cursorSide());
        }
      })
      .catch(() => undefined);
  }, []);
  return side;
}

/** Нарисованные курсоры: угол меняется плавно, а рисовать заново незачем. */
const cursorCache = new Map<number, string>();

/**
 * Курсор «тянуть» вдоль оси, повёрнутой на `angle` градусов.
 *
 * Системные курсоры (`nwse-resize` и прочие) браузер не поворачивает вместе с
 * элементом: у повёрнутой рамки стрелка на углу указывала бы не туда. Поэтому
 * стрелка рисуется самим — в SVG, повёрнутая ровно на угол оси и в размер
 * системного курсора (`side` точек экрана).
 */
function resizeCursor(angle: number, fallback: string, side: number): string {
  // Стрелка двусторонняя: угол, отличающийся на пол-оборота, выглядит так же.
  const degrees = ((Math.round(angle) % 180) + 180) % 180;
  const key = degrees * 1000 + side;
  const cached = cursorCache.get(key);
  if (cached) return cached;
  if (typeof document === 'undefined') return fallback;

  // Двусторонняя стрелка в квадрате 32×32: чёрная с белой обводкой — видна на
  // любом фоне. `paint-order` рисует обводку под заливкой, как раньше на холсте.
  const svg =
    `<svg xmlns="http://www.w3.org/2000/svg" width="${side}" height="${side}" viewBox="0 0 32 32">` +
    `<path transform="rotate(${degrees} 16 16)" fill="#000" stroke="#fff" stroke-width="2.5" ` +
    'stroke-linejoin="round" paint-order="stroke" ' +
    'd="M5 16L11 11.5V14.6H21V11.5L27 16L21 20.5V17.4H11V20.5Z"/></svg>';
  const value = `url("data:image/svg+xml,${encodeURIComponent(svg)}") ${side / 2} ${side / 2}, ${fallback}`;
  cursorCache.set(key, value);
  return value;
}
/** На сколько экранных точек ручка поворота выше рамки. */
const ROTATE_OFFSET = 26;
/** Меньше этого сторона не становится — пункты. */
const MIN_SIDE = 4;

const normalDegrees = (value: number) => {
  const wrapped = ((value % 360) + 360) % 360;
  return wrapped > 180 ? wrapped - 360 : wrapped;
};

/** Оси картинки на экране: вдоль строк и вдоль столбцов (ось Y вниз). */
function axes(rotation: number) {
  const rad = (rotation * Math.PI) / 180;
  return { u: { x: Math.cos(rad), y: Math.sin(rad) }, v: { x: -Math.sin(rad), y: Math.cos(rad) } };
}

function sameShape(a: ImageShape, b: ImageShape): boolean {
  return (
    Math.abs(a.centerX - b.centerX) < 0.01 &&
    Math.abs(a.centerY - b.centerY) < 0.01 &&
    Math.abs(a.width - b.width) < 0.01 &&
    Math.abs(a.height - b.height) < 0.01 &&
    Math.abs(normalDegrees(a.rotation - b.rotation)) < 0.01 &&
    a.flipped === b.flipped
  );
}

export function TransformFrame({
  box,
  scale,
  shape,
  free,
  onCommit,
  onMenu,
  onDoubleClick,
}: {
  box: SheetBox;
  scale: number;
  shape: ImageShape;
  /** Свободная трансформация: углы не держат пропорции. */
  free: boolean;
  onCommit: (shape: ImageShape) => void;
  onMenu: (event: React.MouseEvent) => void;
  onDoubleClick: () => void;
}) {
   const { t } = useLang();
  const [live, setLive] = useState<ImageShape>(shape);
  const drag = useRef<{ grip: Grip; x: number; y: number; start: ImageShape } | null>(null);

  // Пришёл новый вид из файла — рамка встаёт по нему.
  useEffect(() => setLive(shape), [shape]);

  const begin = (grip: Grip) => (event: React.PointerEvent) => {
    if (event.button !== 0) return;
    event.preventDefault();
    event.stopPropagation();
    event.currentTarget.setPointerCapture(event.pointerId);
    drag.current = { grip, x: event.clientX, y: event.clientY, start: live };
  };

  const move = (event: React.PointerEvent) => {
    const state = drag.current;
    if (!state) return;
    event.stopPropagation();
    const { start, grip } = state;
    const dx = (event.clientX - state.x) / scale;
    const dy = (event.clientY - state.y) / scale;
    const { u, v } = axes(start.rotation);

    if (grip.kind === 'move') {
      setLive({ ...start, centerX: start.centerX + dx, centerY: start.centerY + dy });
      return;
    }

    if (grip.kind === 'rotate') {
      // Где ручка была — над серединой верхней стороны; где она сейчас.
      const reach = start.height / 2 + ROTATE_OFFSET / scale;
      const px = start.centerX - v.x * reach + dx;
      const py = start.centerY - v.y * reach + dy;
      let angle = (Math.atan2(py - start.centerY, px - start.centerX) * 180) / Math.PI + 90;
      if (event.shiftKey) angle = Math.round(angle / 15) * 15;
      setLive({ ...start, rotation: normalDegrees(angle) });
      return;
    }

    // Противоположная ручка стоит на месте; указатель — там, где была
    // ручка, плюс сдвиг мыши.
    const { hx, hy } = grip;
    const anchor = {
      x: start.centerX - (hx * start.width) / 2 * u.x - (hy * start.height) / 2 * v.x,
      y: start.centerY - (hx * start.width) / 2 * u.y - (hy * start.height) / 2 * v.y,
    };
    const pointer = {
      x: start.centerX + (hx * start.width) / 2 * u.x + (hy * start.height) / 2 * v.x + dx,
      y: start.centerY + (hx * start.width) / 2 * u.y + (hy * start.height) / 2 * v.y + dy,
    };
    const along = { x: pointer.x - anchor.x, y: pointer.y - anchor.y };
    let width = hx === 0 ? start.width : Math.max(MIN_SIDE, hx * (along.x * u.x + along.y * u.y));
    let height = hy === 0 ? start.height : Math.max(MIN_SIDE, hy * (along.x * v.x + along.y * v.y));
    // Угол держит пропорции, пока не попросили иначе — как в Word.
    if (hx !== 0 && hy !== 0 && !free && !event.shiftKey) {
      const k = Math.max(width / start.width, height / start.height);
      width = Math.max(MIN_SIDE, start.width * k);
      height = Math.max(MIN_SIDE, start.height * k);
    }
    setLive({
      ...start,
      width,
      height,
      centerX: anchor.x + ((hx * width) / 2) * u.x + ((hy * height) / 2) * v.x,
      centerY: anchor.y + ((hx * width) / 2) * u.y + ((hy * height) / 2) * v.y,
    });
  };

  const end = (event: React.PointerEvent) => {
    const state = drag.current;
    if (!state) return;
    drag.current = null;
    event.currentTarget.releasePointerCapture(event.pointerId);
    if (!sameShape(state.start, live)) onCommit(live);
  };

  const width = live.width * scale;
  const height = live.height * scale;
  const handlers = { onPointerMove: move, onPointerUp: end, onPointerCancel: end };

  // Ось, вдоль которой тянется ручка, — на экране, а не в осях картинки:
  // рамка повёрнута вместе с картинкой, и курсор обязан указывать туда же.
  const cursorSidePx = useSystemCursorSize();
  const gripCursors = useMemo(() => {
    const { u, v } = axes(live.rotation);
    return GRIPS.map((grip) => {
      const dx = grip.hx * u.x + grip.hy * v.x;
      const dy = grip.hx * u.y + grip.hy * v.y;
      return resizeCursor((Math.atan2(dy, dx) * 180) / Math.PI, grip.cursor, cursorSidePx);
    });
  }, [live.rotation, cursorSidePx]);

  return (
    <div
      className="absolute z-40"
      style={{
        left: box.left + live.centerX * scale - width / 2,
        top: box.top + live.centerY * scale - height / 2,
        width,
        height,
        transform: `rotate(${live.rotation}deg)`,
        transformOrigin: 'center',
      }}
    >
      {/* Тело: перенос, правая кнопка — меню, двойной щелчок — заменить. */}
      <div
        className="absolute inset-0 cursor-move outline outline-2 outline-success"
        onPointerDown={begin({ kind: 'move' })}
        onContextMenu={onMenu}
        onDoubleClick={onDoubleClick}
        {...handlers}
      />

      {/* Ручка поворота — над серединой верхней стороны. */}
      <span
        className="pointer-events-none absolute left-1/2 w-px -translate-x-1/2 bg-success"
        style={{ top: -ROTATE_OFFSET, height: ROTATE_OFFSET }}
      />
      <button
        type="button"
        title={t("dialogs.transform.rotateTitle")}
        aria-label={t("dialogs.transform.rotate")}
        className="absolute left-1/2 h-3.5 w-3.5 -translate-x-1/2 -translate-y-1/2 cursor-grab rounded-full border-2 border-white bg-success shadow"
        style={{ top: -ROTATE_OFFSET }}
        onPointerDown={begin({ kind: 'rotate' })}
        {...handlers}
      />

      {GRIPS.map((grip, index) => (
        <button
          key={`${grip.hx}${grip.hy}`}
          type="button"
          aria-label={t("dialogs.transform.resize")}
          title={grip.hx !== 0 && grip.hy !== 0 ? t("dialogs.transform.sizeFree") : t("dialogs.transform.dragSide")}
          className={clsx(
            'absolute h-2.5 w-2.5 -translate-x-1/2 -translate-y-1/2 border border-white bg-success shadow',
            grip.hx !== 0 && grip.hy !== 0 ? 'rounded-sm' : 'rounded-full',
          )}
          style={{
            left: `${(grip.hx + 1) * 50}%`,
            top: `${(grip.hy + 1) * 50}%`,
            cursor: gripCursors[index],
          }}
          onPointerDown={begin({ kind: 'resize', hx: grip.hx, hy: grip.hy })}
          {...handlers}
        />
      ))}

      {/* Размер и угол — пока тянут, видно числа. */}
      <span
        className="pointer-events-none absolute left-1/2 top-full mt-2 whitespace-nowrap rounded bg-sunken/85 px-1.5 py-0.5 text-[10px] tabular-nums text-primary"
        style={{ transform: `translateX(-50%) rotate(${-live.rotation}deg)` }}
      >
        {mm(live.width)} × {mm(live.height)} {t('tools.edit.unit.mm')}{Math.abs(live.rotation) > 0.05 ? ` · ${Math.round(live.rotation * 10) / 10}°` : ''}
      </span>
    </div>
  );
}

/** Пункты → миллиметры, до десятой. */
const mm = (pt: number) => Math.round((pt * 25.4) / 72 * 10) / 10;
const pt = (millimetres: number) => (millimetres * 72) / 25.4;

/**
 * «Размер и положение» — числами, как одноимённое окно Word: стороны в
 * миллиметрах, поворот в градусах, с замком пропорций.
 */
export function ImageSizeCard({
  position,
  shape,
  pixels,
  onApply,
  onClose,
}: {
  position: MenuPosition;
  shape: ImageShape;
  /** Пиксели картинки — для «исходных пропорций». */
  pixels: { width: number; height: number };
  onApply: (shape: ImageShape) => void;
  onClose: () => void;
}) {
   const { t } = useLang();
  const [width, setWidth] = useState(String(mm(shape.width)));
  const [height, setHeight] = useState(String(mm(shape.height)));
  const [rotation, setRotation] = useState(String(Math.round(shape.rotation * 10) / 10));
  const [lock, setLock] = useState(true);
  const ratio = shape.height / Math.max(shape.width, 0.01);

  const parse = (value: string) => Number(value.replace(',', '.'));
  const valid = parse(width) > 0.5 && parse(height) > 0.5 && Number.isFinite(parse(rotation));

  const field =
    'h-7 w-full rounded border border-line-input bg-sunken px-1.5 text-xs tabular-nums text-primary outline-none focus-visible:border-line-strong';

  const apply = () => {
    if (!valid) return;
    onApply({
      ...shape,
      width: pt(parse(width)),
      height: pt(parse(height)),
      rotation: normalDegrees(parse(rotation)),
    });
    onClose();
  };

  return (
    <FloatingCard position={position} onClose={onClose} width={260}>
      <div
        className="space-y-2.5 p-3"
        onKeyDown={(event) => {
          event.stopPropagation();
          // IME: Enter во время набора подтверждает кандидата, а не применяет.
          if (event.key === 'Enter' && !isComposingEvent(event.nativeEvent)) apply();
        }}
      >
        <p className="text-xs font-semibold text-primary">{t("dialogs.transform.section")}</p>
        <div className="grid grid-cols-2 gap-2">
          <label className="space-y-1 text-[11px] text-secondary">
            {t('dialogs.transform.width')}<input
              autoFocus
              value={width}
              inputMode="decimal"
              onChange={(event) => {
                setWidth(event.target.value);
                if (lock && parse(event.target.value) > 0) setHeight(String(Math.round(parse(event.target.value) * ratio * 10) / 10));
              }}
              className={field}
            />
          </label>
          <label className="space-y-1 text-[11px] text-secondary">
            {t('dialogs.transform.height')}<input
              value={height}
              inputMode="decimal"
              onChange={(event) => {
                setHeight(event.target.value);
                if (lock && parse(event.target.value) > 0) setWidth(String(Math.round((parse(event.target.value) / ratio) * 10) / 10));
              }}
              className={field}
            />
          </label>
        </div>
        <label className="flex items-center gap-2 text-[11px] text-secondary">
          <input type="checkbox" checked={lock} onChange={(event) => setLock(event.target.checked)} className="accent-accent" />
          {t('dialogs.transform.keepRatio')}</label>
        <button
          type="button"
          onClick={() => {
            const natural = pixels.height / Math.max(pixels.width, 1);
            setHeight(String(Math.round(parse(width) * natural * 10) / 10));
          }}
          className="text-[11px] text-accent-soft-fg hover:underline"
        >
          {t('dialogs.transform.resetRatio')}</button>
        <label className="block space-y-1 text-[11px] text-secondary">
          {t('dialogs.transform.rotation')}<input value={rotation} inputMode="decimal" onChange={(event) => setRotation(event.target.value)} className={field} />
        </label>
        <div className="flex justify-end gap-1.5 pt-1">
          <button type="button" onClick={onClose} className="rounded px-2.5 py-1 text-xs text-secondary hover:bg-panel">
            {t('common.cancel')}</button>
          <button
            type="button"
            // Не `disabled`: кнопка остаётся в фокусе и говорит, чего не хватает.
            aria-disabled={!valid}
            onClick={() => valid && apply()}
            className="rounded bg-accent-fill px-2.5 py-1 text-xs font-medium text-accent-fg hover:bg-accent-fill-hover aria-disabled:cursor-not-allowed aria-disabled:bg-panel aria-disabled:text-faint"
          >
            {t('editor.frame.apply')}{!valid && <span className="sr-only">{t("dialogs.transform.enterSize")}</span>}
          </button>
        </div>
      </div>
    </FloatingCard>
  );
}
