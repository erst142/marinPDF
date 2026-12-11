/**
 * Контекстное меню по правой кнопке.
 *
 * Своё, а не системное: системное меню WebView2 предлагает «Обновить» и
 * «Просмотреть код» — в просмотрщике документов это выглядит как случайно
 * забытая отладка.
 *
 * Меню закрывается по клику вне, по Escape и по прокрутке: висящее меню,
 * уехавшее вместе со страницей, — классический раздражитель.
 *
 * Пункт может раскрываться вложенным списком — так устроено «Перевести на»:
 * семнадцать языков в корне меню утопили бы остальные действия.
 */

import clsx from 'clsx';
import { ChevronRight, GripHorizontal, type LucideIcon } from 'lucide-react';
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
  type ReactNode,
  type RefObject,
} from 'react';

import { useLang } from '../lang/react';

import { useEscape, useExit } from './ui';

/** Префикс ключей, под которыми карточки помнят своё место. */
const CARD_STORE = 'marinpdf.card';

/**
 * Границы ширины карточки.
 *
 * Узкое окно бесполезно, широкое — уезжает за край; границы те же, что у
 * ширины перевода в настройках.
 */
const CARD_MIN_WIDTH = 240;
const CARD_MAX_WIDTH = 900;

export interface MenuAction {
  id: string;
  label: string;
  icon?: LucideIcon;
  hint?: string;
  disabled?: boolean;
  danger?: boolean;
  /** Помеченный пункт — например, язык, выбранный сейчас. */
  checked?: boolean;
  /** Вложенный список. У такого пункта `onSelect` не вызывается. */
  children?: MenuAction[];
  onSelect: () => void;
}

export interface MenuPosition {
  x: number;
  y: number;
}

export function ContextMenu({
  position,
  actions,
  onClose,
}: {
  position: MenuPosition;
  actions: (MenuAction | 'separator')[];
  onClose: () => void;
}) {
  const menu = useRef<HTMLDivElement>(null);
  const [placed, setPlaced] = useState<MenuPosition>(position);
  const [open, setOpen] = useState<string | null>(null);
  // Родитель убирает меню сам, поэтому закрытие отложено: меню гаснет, и
  // только потом исчезает.
  const { closing, requestExit } = useExit(120);
  const close = useCallback(() => requestExit(onClose), [requestExit, onClose]);

  // Меню, вылезшее за край окна, — это меню, половину которого не видно.
  // Сдвигаем его внутрь после первой отрисовки, когда известен размер.
  useLayoutEffect(() => {
    const element = menu.current;
    if (!element) return;
    const rect = element.getBoundingClientRect();
    const x = Math.min(position.x, window.innerWidth - rect.width - 8);
    const y = Math.min(position.y, window.innerHeight - rect.height - 8);
    setPlaced({ x: Math.max(8, x), y: Math.max(8, y) });
  }, [position]);

  // Escape — через общий список наложений: меню, открытое поверх окна
  // рецензирования, закрывает только себя, а не всё сразу.
  useEscape(close);

  useEffect(() => {
    const onPointerDown = (event: MouseEvent) => {
      if (!menu.current?.contains(event.target as Node)) close();
    };
    const onScroll = (event: Event) => {
      // Прокрутка внутри меню — не повод его закрывать: длинный список
      // подменю прокручивается сам, и вместе с ним гасло бы всё меню.
      if (menu.current?.contains(event.target as Node)) return;
      close();
    };
    // `capture` для прокрутки: событие не всплывает от вложенного контейнера.
    window.addEventListener('mousedown', onPointerDown);
    window.addEventListener('scroll', onScroll, true);
    window.addEventListener('resize', close);
    return () => {
      window.removeEventListener('mousedown', onPointerDown);
      window.removeEventListener('scroll', onScroll, true);
      window.removeEventListener('resize', close);
    };
  }, [close]);

  // Клавиатура: фокус сразу на первом пункте, стрелки ходят по пунктам,
  // вправо раскрывает вложенный список, влево — возвращает к пункту. После
  // закрытия фокус возвращается туда, где был до меню.
  const previous = useRef<HTMLElement | null>(null);
  useEffect(() => {
    previous.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    menu.current?.querySelector<HTMLElement>('[role="menuitem"]:not([disabled])')?.focus();
    return () => {
      if (previous.current?.isConnected) previous.current.focus();
    };
  }, []);

  const onKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    if (event.key === 'ArrowRight') {
      const item = document.activeElement as HTMLElement | null;
      const id = item?.dataset.actionId;
      if (!item || !id || item.getAttribute('aria-haspopup') !== 'menu') return;
      event.preventDefault();
      setOpen(id);
      // Вложенный список появится после отрисовки — тогда и фокус.
      window.setTimeout(() => {
        menu.current
          ?.querySelector<HTMLElement>(`[data-submenu="${id}"] [role="menuitem"]:not([disabled])`)
          ?.focus();
      }, 0);
      return;
    }
    if (event.key === 'ArrowLeft' && open) {
      event.preventDefault();
      const id = open;
      setOpen(null);
      menu.current?.querySelector<HTMLElement>(`[data-action-id="${id}"]`)?.focus();
      return;
    }
    moveFocus(menu.current, event);
  };

  return (
    <div
      ref={menu}
      role="menu"
      onKeyDown={onKeyDown}
      style={{ left: placed.x, top: placed.y }}
      // Без `overflow-hidden`: вложенный список выходит за рамку меню, и
      // корень обрезал бы его по своему краю.
      className={clsx(
        'fixed z-50 min-w-[210px] rounded-lg border border-line-mid bg-base py-1 shadow-2xl',
        closing ? 'mp-anim-fade-out' : 'mp-anim-fade',
      )}
    >
      {actions.map((action, index) => {
        if (action === 'separator') {
          return <div key={`sep-${index}`} className="my-1 h-px bg-panel" />;
        }
        if (action.children) {
          return (
            <div
              key={action.id}
              className="relative"
              onMouseEnter={() => setOpen(action.id)}
              onMouseLeave={() => setOpen((current) => (current === action.id ? null : current))}
            >
              <MenuItem
                action={action}
                open={open === action.id}
                onClick={() => setOpen((current) => (current === action.id ? null : action.id))}
              />
              {open === action.id && (
                <Submenu
                  id={action.id}
                  parent={menu}
                  items={action.children}
                  onClose={close}
                  onBack={() => setOpen(null)}
                />
              )}
            </div>
          );
        }
        return (
          <MenuItem
            key={action.id}
            action={action}
            onClick={() => {
              action.onSelect();
              close();
            }}
          />
        );
      })}
    </div>
  );
}

function MenuItem({
  action,
  open,
  onClick,
}: {
  action: MenuAction;
  open?: boolean;
  onClick: () => void;
}) {
  const Icon = action.icon;
  return (
    <button
      type="button"
      role="menuitem"
      data-action-id={action.id}
      aria-haspopup={action.children ? 'menu' : undefined}
      aria-expanded={action.children ? open : undefined}
      disabled={action.disabled}
      onClick={onClick}
      className={clsx(
        'flex w-full items-center gap-2.5 px-3 py-1.5 text-left text-xs transition-colors',
        action.disabled
          ? 'cursor-not-allowed text-faint'
          : action.danger
            ? 'text-danger-fg hover:bg-danger-soft'
            : open
              ? 'bg-panel text-primary'
              : 'text-primary hover:bg-panel',
        action.checked && 'font-semibold text-accent-soft-fg',
      )}
    >
      {Icon ? <Icon className="h-3.5 w-3.5 shrink-0" /> : <span className="w-3.5 shrink-0" />}
      <span className="flex-1">{action.label}</span>
      {action.hint && <kbd className="shrink-0 text-[10px] text-faint">{action.hint}</kbd>}
      {action.children && <ChevronRight className="h-3.5 w-3.5 shrink-0 text-muted" />}
    </button>
  );
}

/**
 * Вложенный список справа от пункта — или слева, если справа не хватает окна.
 *
 * Высота ограничена окном и прокручивается сама: список языков длиннее, чем
 * помещается под пунктом у нижнего края экрана.
 */
/**
 * Стрелки внутри меню: перевод фокуса по пунктам, Home и End — к краям.
 * Чужие вложенные списки не трогаем: пункт принадлежит только своему меню.
 */
function moveFocus(menu: HTMLElement | null, event: ReactKeyboardEvent<HTMLDivElement>): void {
  if (!menu) return;
  const items = Array.from(
    menu.querySelectorAll<HTMLElement>('[role="menuitem"]:not([disabled])'),
  ).filter((item) => item.closest('[role="menu"]') === menu);
  if (items.length === 0) return;
  const at = items.indexOf(document.activeElement as HTMLElement);
  const last = items.length - 1;
  const next =
    event.key === 'ArrowDown'
      ? (at + 1) % items.length
      : event.key === 'ArrowUp'
        ? (at - 1 + items.length) % items.length
        : event.key === 'Home'
          ? 0
          : event.key === 'End'
            ? last
            : -1;
  if (next < 0) return;
  event.preventDefault();
  items[next].focus();
}

function Submenu({
  id,
  parent,
  items,
  onClose,
  onBack,
}: {
  id: string;
  parent: RefObject<HTMLDivElement | null>;
  items: MenuAction[];
  onClose: () => void;
  /** Влево: закрыть вложенный список и вернуться к пункту, который его раскрыл. */
  onBack: () => void;
}) {
  const list = useRef<HTMLDivElement>(null);
  const [side, setSide] = useState<{ left: boolean; shift: number }>({ left: false, shift: 0 });

  useLayoutEffect(() => {
    const element = list.current;
    const host = parent.current;
    if (!element || !host) return;
    const rect = element.getBoundingClientRect();
    const hostRect = host.getBoundingClientRect();
    const left = hostRect.right + rect.width + 8 > window.innerWidth;
    const overflow = rect.bottom - (window.innerHeight - 8);
    setSide({ left, shift: overflow > 0 ? -overflow : 0 });
  }, [parent]);

  return (
    <div
      ref={list}
      role="menu"
      data-submenu={id}
      onKeyDown={(event) => {
        // Клавиши подменю не должны доходить до корневого меню: там
        // `moveFocus` искал бы пункт среди корневых, не нашёл бы (в подменю
        // свои) и увёл бы фокус на первый пункт корня. Escape остаётся: его
        // разбирает окно, а остановка всплытия обрывает и его.
        if (event.key !== 'Escape') event.stopPropagation();
        if (event.key === 'ArrowLeft') {
          event.preventDefault();
          event.stopPropagation();
          onBack();
          parent.current?.querySelector<HTMLElement>(`[data-action-id="${id}"]`)?.focus();
          return;
        }
        moveFocus(list.current, event);
      }}
      style={{ top: side.shift - 4 }}
      className={clsx(
        'mp-anim-fade absolute z-50 max-h-[70vh] min-w-[180px] overflow-y-auto rounded-lg border border-line-mid bg-base py-1 shadow-2xl',
        side.left ? 'right-full mr-0.5' : 'left-full ml-0.5',
      )}
    >
      {items.map((item) => (
        <MenuItem
          key={item.id}
          action={item}
          onClick={() => {
            item.onSelect();
            onClose();
          }}
        />
      ))}
    </div>
  );
}

/**
 * Всплывающая карточка у курсора — основа для окна перевода.
 *
 * ## Окно можно переставить и растянуть
 *
 * Карточка появляется под курсором и остаётся там, пока её не закроют. Но
 * человек переводит не слово, а абзац: окно нужно сдвинуть в свободное место
 * страницы и растянуть по ширине. Раньше это было невозможно — карточка стояла
 * там, где щёлкнули, и размер её задавался константой.
 *
 * Поэтому у карточки есть ручка переноса (правый верхний угол) и ручка
 * растяжения (правый нижний). Положение и ширина запоминаются: окно перевода
 * открывается в следующий раз там же, куда его отодвинули, — а не снова под
 * курсором.
 *
 * Запоминание — по ключу `storageKey`. Без него карточка работает как раньше:
 * появляется у курсора и ничего не помнит.
 */
export function FloatingCard({
  position,
  onClose,
  width = 340,
  storageKey,
  children,
}: {
  position: MenuPosition;
  onClose: () => void;
  width?: number;
  /** Ключ, под которым положение и ширина запоминаются между открытиями. */
  storageKey?: string;
  children: ReactNode;
}) {
  const { t } = useLang();
  const card = useRef<HTMLDivElement>(null);
  // Родитель убирает карточку сам, поэтому закрытие отложено: карточка гаснет,
  // и только потом исчезает.
  const { closing, requestExit } = useExit(120);
  const close = useCallback(() => requestExit(onClose), [requestExit, onClose]);
  // Запомненное положение и ширина: окно перевода открывается там же, куда
  // его отодвинули в прошлый раз.
  const restored = useMemo(() => (storageKey ? readCardPlace(storageKey) : null), [storageKey]);
  const [placed, setPlaced] = useState<MenuPosition>(
    restored ? { x: restored.x, y: restored.y } : position,
  );
  const [cardWidth, setCardWidth] = useState(restored?.width ?? width);

  // Перенос и растяжение — на указателе, а не на `mousedown`: HTML5-drag в
  // WebView2 работает через раз, а карточку двигают мышью.
  const gesture = useRef<
    | { kind: 'move'; pointerId: number; dx: number; dy: number }
    | { kind: 'resize'; pointerId: number; startX: number; startWidth: number }
    | null
  >(null);

  useLayoutEffect(() => {
    const element = card.current;
    if (!element) return;
    const rect = element.getBoundingClientRect();
    setPlaced((current) => {
      // Запомненное положение уважаем: человек сдвинул окно туда, где ему
      // удобно, и не хочет, чтобы оно возвращалось под курсор.
      const wanted = restored ? current : position;
      return {
        x: Math.max(8, Math.min(wanted.x, window.innerWidth - rect.width - 8)),
        y: Math.max(8, Math.min(wanted.y, window.innerHeight - rect.height - 8)),
      };
    });
  }, [position, restored]);

  // Запоминаем при отпускании: писать в хранилище на каждом кадре переноса
  // незачем.
  useEffect(() => {
    if (!storageKey) return;
    const timer = window.setTimeout(() => {
      writeCardPlace(storageKey, { x: placed.x, y: placed.y, width: cardWidth });
    }, 200);
    return () => window.clearTimeout(timer);
  }, [storageKey, placed, cardWidth]);

  useEffect(() => {
    const onPointerDown = (event: MouseEvent) => {
      if (!card.current?.contains(event.target as Node)) close();
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'Escape') close();
    };
    window.addEventListener('mousedown', onPointerDown);
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('mousedown', onPointerDown);
      window.removeEventListener('keydown', onKey);
    };
  }, [close]);

  const onGripDown = (event: React.PointerEvent<HTMLElement>) => {
    event.preventDefault();
    event.stopPropagation();
    (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
    gesture.current = {
      kind: 'move',
      pointerId: event.pointerId,
      dx: event.clientX - placed.x,
      dy: event.clientY - placed.y,
    };
  };

  const onGripMove = (event: React.PointerEvent<HTMLElement>) => {
    const state = gesture.current;
    if (!state || state.kind !== 'move' || state.pointerId !== event.pointerId) return;
    setPlaced({
      x: Math.max(0, Math.min(event.clientX - state.dx, window.innerWidth - 80)),
      y: Math.max(0, Math.min(event.clientY - state.dy, window.innerHeight - 40)),
    });
  };

  const onResizeDown = (event: React.PointerEvent<HTMLElement>) => {
    event.preventDefault();
    event.stopPropagation();
    (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
    gesture.current = {
      kind: 'resize',
      pointerId: event.pointerId,
      startX: event.clientX,
      startWidth: cardWidth,
    };
  };

  const onResizeMove = (event: React.PointerEvent<HTMLElement>) => {
    const state = gesture.current;
    if (!state || state.kind !== 'resize' || state.pointerId !== event.pointerId) return;
    // Узкое окно бесполезно, широкое — уезжает за край; границы те же, что у
    // ширины в `translate` в настройках.
    setCardWidth(
      Math.max(
        CARD_MIN_WIDTH,
        Math.min(state.startWidth + event.clientX - state.startX, CARD_MAX_WIDTH),
      ),
    );
  };

  const endGesture = (event: React.PointerEvent<HTMLElement>) => {
    const state = gesture.current;
    if (!state || state.pointerId !== event.pointerId) return;
    gesture.current = null;
    (event.currentTarget as HTMLElement).releasePointerCapture?.(event.pointerId);
  };

  return (
    <div
      ref={card}
      style={{ left: placed.x, top: placed.y, width: cardWidth }}
      className={clsx(
        'fixed z-50 overflow-hidden rounded-xl border border-line-mid bg-base shadow-2xl',
        closing ? 'mp-anim-fade-out' : 'mp-anim-fade',
      )}
    >
      {children}
      {/* Ручка переноса: окно уезжает туда, куда его отодвинули. Кнопка, а не
          безымянный уголок: с клавиатуры окно тоже должно двигаться. */}
      <button
        type="button"
        aria-label={t("dialogs.window.move")}
        title={t("dialogs.window.move")}
        onPointerDown={onGripDown}
        onPointerMove={onGripMove}
        onPointerUp={endGesture}
        onPointerCancel={endGesture}
        onKeyDown={(event) => {
          // Шаг — шестнадцать точек, а с Shift — по одной: так окно можно
          // поставить точно.
          const step = event.shiftKey ? 1 : 16;
          const dx = event.key === 'ArrowLeft' ? -step : event.key === 'ArrowRight' ? step : 0;
          const dy = event.key === 'ArrowUp' ? -step : event.key === 'ArrowDown' ? step : 0;
          if (dx === 0 && dy === 0) return;
          event.preventDefault();
          setPlaced((current) => ({
            x: Math.max(0, Math.min(current.x + dx, window.innerWidth - 80)),
            y: Math.max(0, Math.min(current.y + dy, window.innerHeight - 40)),
          }));
        }}
        className="absolute right-0 top-0 z-10 flex h-5 w-5 cursor-grab items-center justify-center text-faint hover:bg-raised hover:text-secondary active:cursor-grabbing"
      >
        <GripHorizontal className="h-3.5 w-3.5 rotate-90" />
      </button>
      {/* Ручка растяжения: ширина окна. Разделитель с диапазоном — так его
          объявляют и стрелками двигают: без этого ширину нельзя было бы
          ни изменить, ни узнать с клавиатуры. */}
      <button
        type="button"
        role="separator"
        aria-orientation="vertical"
        aria-label={t("dialogs.window.width")}
        aria-valuenow={cardWidth}
        aria-valuemin={CARD_MIN_WIDTH}
        aria-valuemax={CARD_MAX_WIDTH}
        title={t("dialogs.window.width")}
        onPointerDown={onResizeDown}
        onPointerMove={onResizeMove}
        onPointerUp={endGesture}
        onPointerCancel={endGesture}
        onKeyDown={(event) => {
          const step = event.shiftKey ? 1 : 16;
          const delta = event.key === 'ArrowLeft' ? -step : event.key === 'ArrowRight' ? step : 0;
          if (delta === 0) return;
          event.preventDefault();
          setCardWidth((current) =>
            Math.max(CARD_MIN_WIDTH, Math.min(current + delta, CARD_MAX_WIDTH)),
          );
        }}
        className="absolute bottom-0 right-0 z-10 flex h-3 w-3 cursor-se-resize items-end justify-end hover:bg-raised"
      >
        {/* Видимый уголок: без него не видно, что это вообще кнопка. */}
        <span
          aria-hidden="true"
          className="h-0 w-0 border-b-[6px] border-l-[6px] border-b-transparent border-l-line-strong"
        />
      </button>
    </div>
  );
}

/** Где и какого размера карточка стояла в прошлый раз. */
interface CardPlace {
  x: number;
  y: number;
  width: number;
}

/**
 * Запомненное положение карточки.
 *
 * Хранилище может быть недоступно (закрытый профиль, запрет) — тогда карточка
 * просто встанет под курсором, как и раньше.
 */
function readCardPlace(key: string): CardPlace | null {
  try {
    const raw = window.localStorage.getItem(`${CARD_STORE}.${key}`);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as Partial<CardPlace>;
    if (
      typeof parsed.x !== 'number' ||
      typeof parsed.y !== 'number' ||
      typeof parsed.width !== 'number'
    ) {
      return null;
    }
    return { x: parsed.x, y: parsed.y, width: parsed.width };
  } catch {
    return null;
  }
}

function writeCardPlace(key: string, place: CardPlace): void {
  try {
    window.localStorage.setItem(`${CARD_STORE}.${key}`, JSON.stringify(place));
  } catch {
    // Хранилище недоступно — карточка просто не запомнит своё место.
  }
}
