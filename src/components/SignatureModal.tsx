/**
 * Рукописная подпись: нарисовать или взять из фотографии.
 *
 * Два способа — потому что подписывают по-разному: на планшете рисуют
 * стилусом, на бумаге подписывают и потом фотографируют. Во втором случае
 * фон убирается: без него на листе ляжет белый прямоугольник.
 *
 * Готовая подпись вставляется на лист обычной картинкой — тем же
 * инструментом, что и любая другая: рамка с ручками, поворот, размер.
 *
 * ## Почему своя отрисовка, а не готовый компонент
 *
 * Рисование стилусом требует `pointerEvent.pressure` — нажатие должно быть
 * сильнее или слабее, и толщина штриха от этого зависит. И сглаживание
 * нужно своё: линия из точек выглядит ломаной, а кривая через средние
 * точки — как чернила.
 */

import { Camera, Eraser, PenLine, Upload } from 'lucide-react';
import { useCallback, useEffect, useRef, useState } from 'react';

import { useLang } from '../lang/react';

import * as api from '../api/client';
import {
  pngBytes,
  readRecentSignatures,
  rememberSignature,
  writeBinaryFile,
} from '../app/signature';
import { useStore } from '../app/store';
import { DEFAULT_EDITOR_OPTIONS, useView } from '../app/view';
import { Button, Callout, Dialog, Field, Segmented } from './ui';

/** Цвета чернил: тёмные, на белой бумаге читаются. */
const INKS = ['#000000', '#1e3a8a', '#4c1d95'];

/** Толщина пера, пиксели. */
const WIDTHS = [1.5, 2.5, 4];

/** Поле листа под рисунком: ширина и высота в точках устройства. */
const CANVAS_W = 640;
const CANVAS_H = 240;

/** Отступ вокруг нарисованного, в пикселях. */
const PADDING = 4;

interface Point {
  x: number;
  y: number;
  /** Давление стилуса; 0 — мышь или палец. */
  pressure: number;
}

/** Средняя точка между двумя: через неё проходит сглаженная кривая. */
function midpoint(left: Point, right: Point): Point {
  return { x: (left.x + right.x) / 2, y: (left.y + right.y) / 2, pressure: 0 };
}

/** Толщина штриха в этой точке: стилус давит сильнее — линия толще. */
function lineWidth(point: Point, base: number): number {
  if (point.pressure <= 0) return base;
  return base * (0.4 + point.pressure * 1.2);
}

/** Один штрих: кривая через средние точки соседних координат. */
function drawStroke(
  context: CanvasRenderingContext2D,
  points: Point[],
  color: string,
  base: number,
): void {
  if (points.length === 0) return;
  context.strokeStyle = color;
  context.lineCap = 'round';
  context.lineJoin = 'round';
  if (points.length === 1) {
    context.fillStyle = color;
    context.beginPath();
    context.arc(points[0].x, points[0].y, base / 2, 0, Math.PI * 2);
    context.fill();
    return;
  }

  let previous = midpoint(points[0], points[1]);
  context.beginPath();
  context.moveTo(previous.x, previous.y);
  for (let index = 1; index < points.length - 1; index += 1) {
    const current = points[index];
    const next = midpoint(current, points[index + 1]);
    context.lineWidth = lineWidth(current, base);
    context.beginPath();
    context.moveTo(previous.x, previous.y);
    context.quadraticCurveTo(current.x, current.y, next.x, next.y);
    context.stroke();
    previous = next;
  }
  const last = points[points.length - 1];
  context.lineWidth = lineWidth(last, base);
  context.beginPath();
  context.moveTo(previous.x, previous.y);
  context.lineTo(last.x, last.y);
  context.stroke();
}

/**
 * Обрезка по непрозрачным пикселям.
 *
 * Пустое поле после подписи не нужно: в документе остаётся рамка, и
 * подпись в ней выглядит мелкой. Отступ в четыре пикселя — чтобы края
 * чернил не срезались.
 */
function cropToInk(source: HTMLCanvasElement): HTMLCanvasElement {
  const context = source.getContext('2d');
  if (!context) return source;
  const { data } = context.getImageData(0, 0, source.width, source.height);
  let top = source.height;
  let left = source.width;
  let right = 0;
  let bottom = 0;
  for (let y = 0; y < source.height; y += 1) {
    for (let x = 0; x < source.width; x += 1) {
      if (data[(y * source.width + x) * 4 + 3] === 0) continue;
      if (y < top) top = y;
      if (y > bottom) bottom = y;
      if (x < left) left = x;
      if (x > right) right = x;
    }
  }
  if (right < left || bottom < top) return source;

  const width = right - left + 1 + PADDING * 2;
  const height = bottom - top + 1 + PADDING * 2;
  const result = document.createElement('canvas');
  result.width = width;
  result.height = height;
  const target = result.getContext('2d');
  if (!target) return source;
  target.drawImage(
    source,
    Math.max(left - PADDING, 0),
    Math.max(top - PADDING, 0),
    width,
    height,
    0,
    0,
    width,
    height,
  );
  return result;
}

/**
 * Убрать фон с фотографии подписи.
 *
 * Бумага — это светлое и нецветное: яркость выше порога и насыщенность
 * ниже 45 — значит, это фон, и он становится прозрачным. У самой границы
 * прозрачность идёт плавно, иначе край подписи обрезался бы ступенькой.
 */
function removeBackground(image: ImageData, threshold: number): ImageData {
  const data = image.data;
  for (let index = 0; index < data.length; index += 4) {
    const red = data[index];
    const green = data[index + 1];
    const blue = data[index + 2];
    const lightness = 0.299 * red + 0.587 * green + 0.114 * blue;
    const saturation = Math.max(red, green, blue) - Math.min(red, green, blue);

    if (lightness > threshold && saturation < 45) {
      data[index + 3] = 0;
      continue;
    }
    if (lightness >= threshold - 25 && lightness <= threshold) {
      data[index + 3] = Math.round((255 * (threshold - lightness)) / 25);
      continue;
    }
    // Остальное — чернила: усиливаем контраст, чтобы подпись не бледнела.
    const boosted = Math.min(255, Math.max(0, (lightness - 90) * 1.4 + 90));
    const scale = lightness > 0 ? boosted / lightness : 1;
    data[index] = Math.min(255, Math.round(red * scale));
    data[index + 1] = Math.min(255, Math.round(green * scale));
    data[index + 2] = Math.min(255, Math.round(blue * scale));
  }
  return image;
}

export function SignatureModal({ onClose }: { onClose: () => void }) {
   const { t } = useLang();
  const { active, notify, editInPlace } = useStore();
  const view = useView();
  const [tab, setTab] = useState<'draw' | 'photo'>('draw');
  const [ink, setInk] = useState(INKS[0]);
  const [width, setWidth] = useState(WIDTHS[1]);
  const [threshold, setThreshold] = useState(190);
  const [ready, setReady] = useState<string | null>(null);
  const [recent, setRecent] = useState<string[]>(() => readRecentSignatures());
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const strokes = useRef<Point[][]>([]);
  const current = useRef<Point[] | null>(null);
  /** Во сколько раз точка устройства мельче точки CSS: в столько же и холст. */
  const ratio = useRef(window.devicePixelRatio || 1);

  /** Перерисовать лист: все штрихи заново. */
  const repaint = useCallback(() => {
    const canvas = canvasRef.current;
    const context = canvas?.getContext('2d');
    if (!canvas || !context) return;
    context.setTransform(ratio.current, 0, 0, ratio.current, 0, 0);
    context.clearRect(0, 0, canvas.width, canvas.height);
    for (const stroke of strokes.current) drawStroke(context, stroke, ink, width);
  }, [ink, width]);

  /**
   * Холст — в точках устройства, а не в точках CSS.
   *
   * Раньше полотно оставалось 640×240, а штрихи рисовались с растяжением на
   * `devicePixelRatio`: на экране с масштабом 125–150 % чернила ложились в
   * полтора раза дальше от левого верхнего угла, чем стоял курсор. Теперь
   * растяжение и размер холста — одно и то же число, и точка указателя
   * попадает ровно под перо. Заодно подпись не мылится на плотном экране.
   */
  useEffect(() => {
    let query: MediaQueryList | null = null;

    const apply = () => {
      const canvas = canvasRef.current;
      if (!canvas) return;
      const next = window.devicePixelRatio || 1;
      ratio.current = next;
      const width = Math.round(CANVAS_W * next);
      const height = Math.round(CANVAS_H * next);
      // Присваивание размера стирает холст и сбрасывает растяжение — поэтому
      // меняем его только когда он правда другой, и сразу перерисовываем.
      if (canvas.width !== width || canvas.height !== height) {
        canvas.width = width;
        canvas.height = height;
      }
      repaint();
    };

    const onChange = () => {
      apply();
      watch();
    };

    /** Масштаб экрана сменился (окно переехало на другой монитор). */
    const watch = () => {
      query?.removeEventListener('change', onChange);
      query = window.matchMedia(`(resolution: ${window.devicePixelRatio}dppx)`);
      query.addEventListener('change', onChange);
    };

    apply();
    watch();
    return () => query?.removeEventListener('change', onChange);
  }, [repaint]);

  /** Точка указателя в координатах полотна. */
  const pointOf = (event: React.PointerEvent<HTMLCanvasElement>): Point => {
    const canvas = canvasRef.current;
    if (!canvas) return { x: 0, y: 0, pressure: 0 };
    const rect = canvas.getBoundingClientRect();
    // Рамка вокруг холста в расчёт не идёт: чернила ложатся на поле, а не на
    // рамку, иначе штрих уезжал бы на её толщину.
    const left = rect.left + canvas.clientLeft;
    const top = rect.top + canvas.clientTop;
    const width = canvas.clientWidth || rect.width;
    const height = canvas.clientHeight || rect.height;
    return {
      x: ((event.clientX - left) / width) * CANVAS_W,
      y: ((event.clientY - top) / height) * CANVAS_H,
      pressure: event.pressure > 0 ? event.pressure : 0,
    };
  };

  const onPointerDown = (event: React.PointerEvent<HTMLCanvasElement>) => {
    event.currentTarget.setPointerCapture(event.pointerId);
    const stroke = [pointOf(event)];
    current.current = stroke;
    strokes.current.push(stroke);
    repaint();
  };

  const onPointerMove = (event: React.PointerEvent<HTMLCanvasElement>) => {
    const stroke = current.current;
    if (!stroke) return;
    stroke.push(pointOf(event));
    repaint();
  };

  const onPointerUp = () => {
    current.current = null;
    // Штрих закончен — сразу обрезаем пустые поля: подпись должна быть
    // плотной, иначе в документе она встанет мелкой.
    const canvas = canvasRef.current;
    if (!canvas) return;
    const cropped = cropToInk(canvas);
    setReady(cropped.toDataURL('image/png'));
  };

  const clear = () => {
    strokes.current = [];
    current.current = null;
    setReady(null);
    repaint();
  };

  /** Фотография подписи: фон убирается, остаётся чернило. */
  const onPhoto = async (file: File) => {
    setError(null);
    try {
      const bitmap = await createImageBitmap(file);
      const canvas = document.createElement('canvas');
      canvas.width = bitmap.width;
      canvas.height = bitmap.height;
      const context = canvas.getContext('2d');
      if (!context) throw new Error(t("dialogs.signature.imageFailed"));
      context.drawImage(bitmap, 0, 0);
      const image = context.getImageData(0, 0, canvas.width, canvas.height);
      context.putImageData(removeBackground(image, threshold), 0, 0);
      const cropped = cropToInk(canvas);
      setReady(cropped.toDataURL('image/png'));
    } catch (failure) {
      setError(String(failure));
    }
  };

  /** Вставить подпись на лист — обычной картинкой, с рамкой. */
  const insert = async (dataUrl: string) => {
    if (!active) return;
    setBusy(true);
    setError(null);
    try {
      const path = await api.scratchDocument(t("dialogs.signature.scratchName"), 'png');
      await writeBinaryFile(path, pngBytes(dataUrl));
      const geometry = active.info?.pages[view.page - 1];
      const pageWidth = geometry?.widthPt ?? 595;
      const pageHeight = geometry?.heightPt ?? 842;
      // Рамка — в нижней трети листа, там, где подпись и стоит.
      const rect = {
        left: pageWidth * 0.3,
        top: pageHeight * 0.72,
        width: pageWidth * 0.4,
        height: pageHeight * 0.1,
      };
      const done = await editInPlace(
        active,
        t("dialogs.signature.title"),
        (source, output) =>
          api.editorInsertImage(
            source,
            { page: view.page, rect, imagePath: path, keepAspect: true },
            output,
          ),
        { pages: [view.page] },
      );
      if (!done) return;
      rememberSignature(dataUrl);
      setRecent(readRecentSignatures());
      notify({
        kind: 'success',
        title: t("dialogs.signature.inserted"),
        detail: t('tools.common.saveToApply'),
      });
      // Режим правки картинок: у подписи появляется рамка с ручками — её
      // можно перетащить, повернуть и уменьшить.
      view.setEditorOnPage({
        action: 'image',
        draft: null,
        options: view.editorOnPage?.options ?? DEFAULT_EDITOR_OPTIONS,
      });
      view.setTool('edit');
      onClose();
    } catch (failure) {
      setError(String(failure));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Dialog
      title={t("dialogs.signature.title")}
      description={t("dialogs.signature.description")}
      icon={<PenLine className="h-4 w-4" />}
      maxWidth="max-w-2xl"
      onClose={onClose}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            {t('common.close')}</Button>
          <Button
            variant="primary"
            loading={busy}
            disabled={!ready}
            disabledReason={t("dialogs.signature.disabledReason")}
            onClick={() => ready && void insert(ready)}
          >
            {t('dialogs.signature.insert')}</Button>
        </>
      }
    >
      <div className="space-y-4">
        <Segmented
          value={tab}
          onChange={setTab}
          options={[
            { value: 'draw', label: t("dialogs.signature.mode.draw") },
            { value: 'photo', label: t("dialogs.signature.mode.photo") },
          ]}
        />

        {tab === 'draw' ? (
          <>
            <div className="flex flex-wrap items-center gap-3">
              <div className="flex items-center gap-1.5">
                {INKS.map((color) => (
                  <button
                    key={color}
                    type="button"
                    aria-label={t('dialogs.signature.inkColour', { colour: color })}
                    onClick={() => setInk(color)}
                    className={`h-6 w-6 rounded-full border-2 ${
                      ink === color ? 'border-accent' : 'border-transparent'
                    }`}
                    style={{ background: color }}
                  />
                ))}
              </div>
              <div className="flex items-center gap-1.5">
                {WIDTHS.map((value) => (
                  <button
                    key={value}
                    type="button"
                    aria-label={t('dialogs.signature.penWidth', { value: value })}
                    onClick={() => setWidth(value)}
                    className={`flex h-6 w-8 items-center justify-center rounded-lg border ${
                      width === value ? 'border-accent bg-accent-soft' : 'border-line'
                    }`}
                  >
                    <span
                      className="rounded-full bg-primary"
                      style={{ width: value, height: value }}
                    />
                  </button>
                ))}
              </div>
              <Button variant="ghost" icon={<Eraser className="h-3.5 w-3.5" />} onClick={clear}>
                {t('settings.files.cache.clear')}</Button>
            </div>

            <canvas
              ref={canvasRef}
              width={CANVAS_W}
              height={CANVAS_H}
              onPointerDown={onPointerDown}
              onPointerMove={onPointerMove}
              onPointerUp={onPointerUp}
              onPointerCancel={onPointerUp}
              className="w-full touch-none rounded-xl border border-line bg-white"
              style={{ aspectRatio: `${CANVAS_W} / ${CANVAS_H}` }}
            />
          </>
        ) : (
          <>
            <label className="flex cursor-pointer flex-col items-center gap-2 rounded-xl border border-dashed border-line-strong bg-base p-6 text-center">
              <Upload className="h-6 w-6 text-muted" />
              <span className="text-sm text-primary">{t("dialogs.signature.choosePhoto")}</span>
              <span className="text-[11px] text-muted">
                {t('dialogs.signature.paperHint')}</span>
              <input
                type="file"
                accept="image/*"
                className="hidden"
                onChange={(event) => {
                  const file = event.target.files?.[0];
                  if (file) void onPhoto(file);
                }}
              />
            </label>

            <Field
              label={t("dialogs.signature.threshold")}
              hint={t("dialogs.signature.thresholdHint")}
            >
              <input
                type="range"
                min={120}
                max={250}
                value={threshold}
                onChange={(event) => setThreshold(Number(event.target.value))}
                className="w-full accent-accent"
              />
              <span className="text-[11px] tabular-nums text-faint">{threshold}</span>
            </Field>
          </>
        )}

        {ready && (
          <div className="flex items-center gap-3 rounded-xl border border-line bg-base p-3">
            {/* Подпись — тёмная на прозрачном, поэтому показываем её на
                белом: иначе в тёмной теме её не видно. */}
            <span className="rounded bg-white px-2 py-1">
              <img src={ready} alt={t("dialogs.signature.readyAlt")} className="max-h-16 w-auto" />
            </span>
            <span className="text-[11px] text-muted">
              {t('dialogs.signature.readyHint')}</span>
          </div>
        )}

        {recent.length > 0 && (
          <div>
            <p className="mb-1 text-[11px] font-medium text-secondary">{t("dialogs.signature.recent")}</p>
            <div className="flex flex-wrap gap-2">
              {recent.map((item) => (
                <button
                  key={item}
                  type="button"
                  onClick={() => void insert(item)}
                  className="rounded-lg border border-line bg-base p-1 transition-colors hover:border-line-strong"
                  title={t("dialogs.signature.insertThis")}
                >
                  <img src={item} alt={t("dialogs.signature.previousAlt")} className="h-10 w-auto" />
                </button>
              ))}
            </div>
          </div>
        )}

        {error && (
          <Callout kind="danger" title={t('ui.failed')}>
            {error}
          </Callout>
        )}

        <p className="flex items-center gap-1.5 text-[11px] text-faint">
          <Camera className="h-3 w-3" />
          {t('dialogs.signature.insertHint')}</p>
      </div>
    </Dialog>
  );
}
