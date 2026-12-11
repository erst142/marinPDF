import clsx from 'clsx';
import { memo, useCallback, useEffect, useRef, useState } from 'react';


/**
 * Картинка с подменой внахлёст: листы просмотрщика и эскизы.
 *
 * Новый адрес у того же `<img>` браузер не догружает поверх прежней картинки,
 * а сбрасывает её: замер в живом окне — один-три кадра с пустым `currentSrc`
 * и нулевой `naturalWidth` на каждую смену, то есть белый лист. При щипке
 * адрес меняется на каждом кадре жеста, и лист мигал — это и было
 * «текст дёргается при зуме». То же при правке «на месте» (смена пропуска) и
 * у эскизов, когда панель стала шире.
 *
 * Поэтому новая картинка грузится вторым `<img>` под прежней и встаёт наверх
 * только раскодированной (`decode()`). Ключ — адрес: узел, который догрузился,
 * тот же самый становится верхним, второй раз браузер его не качает (ответы
 * протокола идут с `no-store`, и свой кэш браузер здесь не выручил бы).
 *
 * Внахлёст — только когда прежняя картинка уже на экране. Не догрузившаяся
 * (эскиз за краем панели с `loading="lazy"`) просто уступает место новой:
 * держать её незачем, а иначе при прокрутке к ней качались бы обе.
 *
 * Занимает родителя целиком (`absolute inset-0`): размер задаёт рамка.
 *
 * ## Смена документа
 *
 * Нанахлёст хорош в пределах одного документа: смена ступени плотности не
 * должна мигать белым листом. Но при переходе на другой документ прежняя
 * картинка — уже чужой страницы, и держать её до загрузки новой нельзя: в
 * левой панели тогда на миг видна чужая книга. Поэтому у компонента есть
 * ключ документа (`documentKey`): сменился — прежняя картинка убирается сразу.
 *
 * ## Повтор после отказа
 *
 * Ядро отказывает в картинке, когда очередь отрисовки переполнена (`503`).
 * Это не ошибка документа, а «сейчас не успеваем» — и браузер такой отказ
 * не повторяет: узел `<img>` останется битым, и страница будет пустой до
 * конца просмотра. Поэтому отказ повторяется нами, с паузой: очередь
 * успевает разгрестись, и страница доезжает.
 *
 * Повторов немного, и они не бесконечны: документ, который не рисуется
 * вообще, повтором не вылечится — и крутиться вокруг него вредно.
 */

/** Сколько раз повторяем отказ. */
const MAX_RETRIES = 3;

/** Пауза перед повтором: чем дальше, тем дольше ждём разгрузки очереди. */
const RETRY_DELAY = 250;

/** Добавляет к адресу признак попытки: без него браузер второй раз не спросит. */
function withRetry(url: string, attempt: number): string {
  const separator = url.includes('?') ? '&' : '?';
  return `${url}${separator}retry=${attempt}`;
}

export const SwapImage = memo(function SwapImage({
  src,
  alt,
  onShown,
  documentKey,
}: {
  src: string;
  alt: string;
  /** Картинка по адресу `src` на экране. */
  onShown?: () => void;
  /** Документ, которому принадлежит картинка: смена убирает прежнюю. */
  documentKey?: string;
}) {
  const [shown, setShown] = useState<{ url: string; loaded: boolean; key?: string }>({
    url: src,
    loaded: false,
    key: documentKey,
  });
  // Попытка повтора. Хранится вместе с адресом: сменился адрес — попытки
  // прежнего документа сбрасываются.
  const [retry, setRetry] = useState({ url: src, attempt: 0 });
  const attempt = retry.url === src ? retry.attempt : 0;
  const url = attempt > 0 ? withRetry(src, attempt) : src;
  // Прежняя картинка показывается, только если она из того же документа.
  const sameDocument = shown.key === documentKey;
  const front = sameDocument && shown.loaded ? shown.url : url;
  const pending = front === url ? null : url;
  const shownRef = useRef(onShown);
  shownRef.current = onShown;
  const wanted = useRef(url);
  wanted.current = url;
  const keyRef = useRef(documentKey);
  keyRef.current = documentKey;
  const attemptRef = useRef(attempt);
  attemptRef.current = attempt;

  // Повтор откладываем: очередь разгружается не мгновенно, а мгновенный
  // повтор снова упрётся в переполнение.
  const timer = useRef<number | null>(null);
  useEffect(() => {
    return () => {
      if (timer.current !== null) window.clearTimeout(timer.current);
    };
  }, []);

  const retryLater = useCallback(() => {
    if (attemptRef.current >= MAX_RETRIES) return false;
    if (timer.current !== null) window.clearTimeout(timer.current);
    const next = attemptRef.current + 1;
    timer.current = window.setTimeout(() => {
      timer.current = null;
      setRetry({ url: src, attempt: next });
    }, RETRY_DELAY * next);
    return true;
  }, [src]);

  const ready = (event: React.SyntheticEvent<HTMLImageElement>, target: string) => {
    const element = event.currentTarget;
    // `decode` отказывает и на битой картинке; тогда меняем всё равно —
    // застрять на прежней хуже. А вот адрес, который успел устареть (щипок
    // ушёл на следующую ступень), наверх не ставим: его узел уже убран, и
    // новый пришлось бы качать заново.
    const swap = () => {
      if (wanted.current !== target) return;
      setShown({ url: target, loaded: true, key: keyRef.current });
      shownRef.current?.();
    };
    element.decode().then(swap, swap);
  };

  const image = (target: string, front: boolean) => (
    <img
      key={target}
      src={target}
      alt={front ? alt : ''}
      draggable={false}
      // Отложенная загрузка поверх собственного отбора видимых страниц:
      // отбор держит в ленте лишь экран с запасом, а `lazy` не даст
      // браузеру качать даже их, пока они не подъехали к окну.
      loading="lazy"
      // Картинку браузер декодирует не мгновенно, а `sync` заставил бы его
      // ждать этого в потоке отрисовки — прокрутка бы дёргалась.
      decoding="async"
      onLoad={
        front
          ? () => {
              setShown({ url: target, loaded: true, key: keyRef.current });
              shownRef.current?.();
            }
          : (event) => ready(event, target)
      }
      onError={(event) => {
        // Отказ — это не «картинка битая», а «ядро не успело»: очередь
        // отрисовки переполнена. Пробуем ещё раз; браузер сам такой запрос
        // не повторит, и страница осталась бы пустой до конца просмотра.
        if (retryLater()) return;
        ready(event, target);
      }}
      className={clsx(
        'pointer-events-none absolute inset-0 block h-full w-full select-none',
        front ? 'z-[1]' : 'z-0',
      )}
    />
  );

  // Список с ключами, а не два места подряд: по месту React счёл бы
  // догрузившийся узел новым и создал бы его заново — с новой загрузкой.
  // Верхний задаёт `z-index`, порядок узлов при подмене не меняется.
  return (
    <div className="absolute inset-0">
      {(pending ? [front, pending] : [front]).map((target) =>
        image(target, target === front),
      )}
    </div>
  );
});
