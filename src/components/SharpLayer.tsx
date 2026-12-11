import { memo, useEffect, useRef, useState } from 'react';

import type { BoxRect } from '../api/types';

/**
 * Картинка видимой области страницы, нарисованная с экрашным разрешением.
 *
 * ## Зачем она нужна
 *
 * Лист рисуется целиком, и разрешение у него ограничено потолком в триста
 * точек на дюйм: на полный A4 это два с половиной мегапикселя по ширине и
 * восемь с половиной по площади, а на листе A3 — вчетверо больше. Дальше
 * расти некуда: страница растёт вместе с числом пикселей.
 *
 * Но на большом зуме видна не страница, а её кусок. Тот же кусок, нарисованный
 * с экрашным разрешением, весит столько же, сколько весила целая страница
 * в потолок, — и выглядит совсем иначе: буквы получаются такими же чёткими,
 * как в исходном документе. Именно это и было «мылом» на двухтысячном зуме:
 * не дефект конвертации, а растянутая в шесть с половиной раз картинка.
 *
 * ## Как она устроена
 *
 * Слой лежит **поверх** листа и закрывает ровно ту область, которую видно.
 * Поэтому он не заменяет картинку страницы, а дополняет её: пока едет новая
 * область, старая остаётся на месте, и страница не мигает белым.
 *
 * ## Порядок слоёв
 *
 * Свой `z-index` у картинки — единица, как у листа и у подсветки найденного.
 * Одинаковый индекс означает, что решает порядок в документе: слой идёт
 * сразу за листом, поэтому подсветка поиска, разметка и текстовый слой
 * остаются поверх — и мышь по-прежнему выделяет текст, а не картинку.
 */

/** Картинка с её местом на странице. */
interface Layer {
  /** Адрес картинки. */
  url: string;
  /** Где на странице она лежит, в пунктах. */
  rect: BoxRect;
}

export const SharpLayer = memo(function SharpLayer({
  url,
  rect,
  scale,
  documentKey,
}: {
  /** Адрес картинки области; `null` — область не нужна. */
  url: string | null;
  /** Где на странице лежит область, в пунктах от левого верхнего угла. */
  rect: BoxRect | null;
  /** Сколько экранных пикселей приходится на пункт. */
  scale: number;
  /** Документ, которому принадлежит картинка: смена убирает прежнюю. */
  documentKey?: string;
}) {
  // Картинка на экране и картинка, которая едет. Обе нужны: первая держит
  // страницу, пока едет вторая.
  const [layers, setLayers] = useState<{ shown: Layer | null; loading: Layer | null }>({
    shown: null,
    loading: null,
  });
  // Текущий адрес: по нему отсекаются запоздалые картинки — пока едет одна,
  // адрес может смениться дважды.
  const wanted = useRef<Layer | null>(null);
  wanted.current = url && rect ? { url, rect } : null;

  useEffect(() => {
    const target = wanted.current;
    setLayers((previous) => {
      if (!target) return { shown: null, loading: null };
      // Та же картинка уже на экране — грузить её второй раз незачем.
      if (previous.shown?.url === target.url) return { shown: previous.shown, loading: null };
      if (previous.loading?.url === target.url) return previous;
      return { shown: previous.shown, loading: target };
    });
    // Зависимость — только адрес. Прямоугольник в него входит, а сам по
    // себе он — объект, и новый объект на каждой перерисовке гонял бы этот
    // эффект по кругу: состояние меняется, компонент перерисовывается, объект
    // новый, эффект снова срабатывает.
  }, [url]);

  // Смена документа: прежняя картинка — уже чужая страница, держать её
  // до загрузки новой нельзя. В отличие от нахлёста листа, тут замена
  // мгновенная: документ сменился — прежнее изображение не про наше.
  const previousKey = useRef(documentKey);
  useEffect(() => {
    if (previousKey.current === documentKey) return;
    previousKey.current = documentKey;
    setLayers({ shown: null, loading: wanted.current });
  }, [documentKey]);

  const ready = (event: React.SyntheticEvent<HTMLImageElement>, target: Layer | null) => {
    if (!target) return;
    const element = event.currentTarget;
    const swap = () => {
      // Адрес устарел: пока ехала эта картинка, область сменилась.
      if (wanted.current?.url !== target.url) return;
      setLayers((previous) =>
        previous.loading?.url === target.url
          ? { shown: target, loading: null }
          : previous,
      );
    };
    element.decode().then(swap, swap);
  };

  const image = (layer: Layer | null, front: boolean) =>
    layer ? (
      <img
        key={layer.url}
        src={layer.url}
        alt=""
        draggable={false}
        decoding="async"
        className="pointer-events-none absolute select-none"
        style={{
          left: layer.rect.x * scale,
          top: layer.rect.y * scale,
          width: layer.rect.width * scale,
          height: layer.rect.height * scale,
          zIndex: 1,
        }}
        onLoad={(event) => ready(event, front ? layers.shown : layers.loading)}
      />
    ) : null;

  return (
    <>
      {image(layers.shown, true)}
      {image(layers.loading, false)}
    </>
  );
});
