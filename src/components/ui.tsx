/**
 * Набор примитивов интерфейса.
 *
 * Все инструменты собираются из этих кирпичей, поэтому поля ввода, кнопки и
 * панели выглядят и ведут себя одинаково во всём приложении: одна правка здесь
 * меняет всё сразу.
 */

import clsx from 'clsx';
import { Check, ChevronDown, ChevronRight, X } from 'lucide-react';
import {
  Fragment,
  createContext,
  useCallback,
  useContext,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
  type ChangeEvent,
  type CSSProperties,
  type KeyboardEvent as ReactKeyboardEvent,
  type ReactNode,
  type RefObject,
} from 'react';
import { createPortal } from 'react-dom';

import { useHints } from '../app/settings';
import { pluralize, t, type CountForms } from '../lang/core';

// ---------------------------------------------------------------------------
// Форматирование
// ---------------------------------------------------------------------------

/** Размер файла в удобочитаемом виде. */
export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return `0 ${t('ui.unit.bytes')}`;
  const units = [
    t('ui.unit.bytes'),
    t('ui.unit.kb'),
    t('ui.unit.mb'),
    t('ui.unit.gb'),
    t('ui.unit.tb'),
  ];
  const power = Math.min(Math.floor(Math.log(bytes) / Math.log(1024)), units.length - 1);
  const value = bytes / 1024 ** power;
  return `${value.toFixed(power === 0 ? 0 : value >= 100 ? 0 : 1)} ${units[power]}`;
}

/** Длительность: миллисекунды превращаются в понятную человеку строку. */
export function formatDuration(ms: number): string {
  if (ms < 1000) return `${Math.round(ms)} ${t('ui.unit.ms')}`;
  if (ms < 60_000) return `${(ms / 1000).toFixed(1)} ${t('ui.unit.s')}`;
  const minutes = Math.floor(ms / 60_000);
  const seconds = Math.round((ms % 60_000) / 1000);
  return `${minutes} ${t('ui.unit.min')} ${seconds} ${t('ui.unit.s')}`;
}

/**
 * Склонение существительного: 1 страница, 2 страницы, 5 страниц.
 *
 * Формы — на оба языка: в русском их три, в английском две. Слово собирается
 * при вызове, а не один раз на модуль, — иначе перевод застыл бы на том
 * языке, который был при загрузке.
 */
export function plural(count: number, forms: CountForms): string {
  return pluralize(count, forms);
}

/** Слово «страница» по числу. */
const pageForms = (): CountForms => ({
  ru: [t('ui.page.one'), t('ui.page.few'), t('ui.page.many')],
  en: [t('ui.page.one'), t('ui.page.many')],
});

/** Слово «файл» по числу. */
const fileForms = (): CountForms => ({
  ru: [t('ui.file.one'), t('ui.file.few'), t('ui.file.many')],
  en: [t('ui.file.one'), t('ui.file.many')],
});

export const pages = (n: number) => plural(n, pageForms());
export const files = (n: number) => plural(n, fileForms());

// ---------------------------------------------------------------------------
// Кнопки
// ---------------------------------------------------------------------------

type ButtonVariant = 'primary' | 'secondary' | 'ghost' | 'danger';

interface ButtonProps {
  children: ReactNode;
  onClick?: () => void;
  variant?: ButtonVariant;
  disabled?: boolean;
  loading?: boolean;
  icon?: ReactNode;
  title?: string;
  type?: 'button' | 'submit';
  className?: string;
  full?: boolean;
  /** Фокус при появлении — кнопка, которую нажмёт Enter. */
  autoFocus?: boolean;
  /**
   * Почему кнопка пока недоступна: «Введите текст», «Выберите страницы».
   *
   * С одним `disabled` кнопка выпадает из порядка фокуса, и человек с
   * клавиатуры не узнаёт, чего именно не хватает. С причиной кнопка остаётся
   * в фокусе, объявляется недоступной и говорит, что нужно сделать.
   */
  disabledReason?: string;
}

const VARIANTS: Record<ButtonVariant, string> = {
  primary:
    'bg-accent-fill hover:bg-accent-fill-hover text-accent-fg border-accent-fill disabled:bg-accent-soft aria-disabled:bg-accent-soft',
  secondary:
    'bg-panel hover:bg-raised text-primary border-line-mid disabled:text-muted aria-disabled:text-muted',
  ghost:
    'bg-transparent hover:bg-panel text-secondary border-transparent disabled:text-faint aria-disabled:text-faint',
  danger:
    'bg-danger hover:bg-danger text-danger-on border-danger-line disabled:bg-danger-soft aria-disabled:bg-danger-soft',
};

export function Button({
  children,
  onClick,
  variant = 'secondary',
  disabled,
  loading,
  icon,
  title,
  type = 'button',
  className,
  full,
  autoFocus,
  disabledReason,
}: ButtonProps) {
  const blocked = Boolean(disabled || loading);
  // Пока идёт работа, кнопку блокируем по-настоящему: нажимать нечего, а
  // причины «недоступно» у неё нет. С причиной — оставляем в фокусе.
  const hard = blocked && !disabledReason;
  const tip = blocked && disabledReason ? disabledReason : title;
  const button = (
    <button
      type={type}
      disabled={hard}
      aria-disabled={blocked && !hard ? true : undefined}
      onClick={blocked ? undefined : onClick}
      autoFocus={autoFocus}
      // Имя кнопки для программы чтения с экрана: если подпись видна глазом,
      // name остаётся подписью, а подсказка идёт ей в пояснение.
      aria-label={typeof children === 'string' ? undefined : title}
      className={clsx(
        'inline-flex items-center justify-center gap-2 rounded-lg border px-3.5 py-2',
        'text-sm font-medium transition-colors disabled:cursor-not-allowed aria-disabled:cursor-not-allowed',
        VARIANTS[variant],
        full && 'w-full',
        className,
      )}
    >
      {loading ? <Spinner /> : icon}
      <span className="truncate">{children}</span>
      {blocked && disabledReason && <span className="sr-only"> — {disabledReason}</span>}
    </button>
  );

  // Подсказка — общая, как везде в окне: системная всплывает мгновенно и
  // выглядит чужой. Без подписи обёртка занимает место кнопки.
  if (!tip) return button;
  return (
    <Tooltip label={tip} className={full ? 'w-full' : undefined}>
      {button}
    </Tooltip>
  );
}

/**
 * Кнопка с флажком: главное действие и список остальных.
 *
 * Нужна там, где действий несколько, но одно из них очевидно главное. Три
 * равноправные кнопки в подвале узкой панели не помещались, а выбор между
 * ними всё равно неравнозначен: девять раз из десяти человек собирает PDF, а
 * «в изображения» и «вставить в открытый» — это редкие случаи. Прятать их в
 * список честнее, чем отнимать место у главного.
 *
 * Список открывается **вверх**: кнопка живёт в подвале, и вниз ему некуда.
 */
export function SplitButton({
  children,
  onClick,
  items,
  variant = 'primary',
  icon,
  disabled,
  loading,
  title,
}: {
  children: ReactNode;
  onClick: () => void;
  items: {
    label: string;
    hint?: string;
    icon?: ReactNode;
    onClick: () => void;
    disabled?: boolean;
  }[];
  variant?: ButtonVariant;
  icon?: ReactNode;
  disabled?: boolean;
  loading?: boolean;
  title?: string;
}) {
  const [open, setOpen] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  // Список гаснет перед уходом, а не пропадает за один кадр.
  const { mounted, leaving } = usePresence(open, 120);

  // Закрытие ловим на фазе перехвата: иначе щелчок по кнопке снаружи успел бы
  // сработать раньше, чем список закроется, и меню моргало бы.
  useEffect(() => {
    if (!open) return;
    const away = (event: PointerEvent) => {
      if (!box.current?.contains(event.target as Node)) setOpen(false);
    };
    const escape = (event: KeyboardEvent) => {
      if (event.key === 'Escape') setOpen(false);
    };
    document.addEventListener('pointerdown', away, true);
    document.addEventListener('keydown', escape);
    return () => {
      document.removeEventListener('pointerdown', away, true);
      document.removeEventListener('keydown', escape);
    };
  }, [open]);

  const usable = items.filter((item) => !item.disabled);

  return (
    <div ref={box} className="relative inline-flex">
      {title ? (
        <Tooltip label={title}>
          <button
            type="button"
            disabled={disabled || loading}
            onClick={onClick}
            className={clsx(
              'inline-flex items-center justify-center gap-2 rounded-l-lg border py-2 pl-3.5 pr-3',
              'text-sm font-medium transition-colors disabled:cursor-not-allowed',
              VARIANTS[variant],
            )}
          >
            {loading ? <Spinner /> : icon}
            <span className="truncate">{children}</span>
          </button>
        </Tooltip>
      ) : (
        <button
          type="button"
          disabled={disabled || loading}
          onClick={onClick}
          className={clsx(
            'inline-flex items-center justify-center gap-2 rounded-l-lg border py-2 pl-3.5 pr-3',
            'text-sm font-medium transition-colors disabled:cursor-not-allowed',
            VARIANTS[variant],
          )}
        >
          {loading ? <Spinner /> : icon}
          <span className="truncate">{children}</span>
        </button>
      )}

      <button
        type="button"
        aria-label={t('ui.saveMoreWays')}
        aria-expanded={open}
        disabled={disabled || loading || usable.length === 0}
        onClick={() => setOpen((value) => !value)}
        className={clsx(
          'inline-flex items-center justify-center rounded-r-lg border border-l-0 px-2',
          'transition-colors disabled:cursor-not-allowed',
          VARIANTS[variant],
        )}
      >
        <ChevronDown className={clsx('h-3.5 w-3.5 transition-transform', open && 'rotate-180')} />
      </button>

      {mounted && (
        <div
          className={clsx(
            'absolute bottom-full right-0 z-20 mb-1.5 w-64 overflow-hidden rounded-lg border border-line-mid bg-base shadow-2xl shadow-black/60',
            leaving ? 'mp-anim-fade-out' : 'mp-anim-fade',
          )}
        >
          {items.map((item) => (
            <button
              key={item.label}
              type="button"
              disabled={item.disabled}
              onClick={() => {
                setOpen(false);
                item.onClick();
              }}
              className="flex w-full items-start gap-2.5 px-3 py-2.5 text-left transition-colors hover:bg-panel disabled:cursor-not-allowed disabled:opacity-40 disabled:hover:bg-transparent"
            >
              {item.icon && <span className="mt-0.5 shrink-0 text-secondary">{item.icon}</span>}
              <span className="min-w-0">
                <span className="block text-sm text-primary">{item.label}</span>
                {item.hint && (
                  <span className="mt-0.5 block text-[11px] leading-snug text-muted">
                    {item.hint}
                  </span>
                )}
              </span>
            </button>
          ))}
        </div>
      )}
    </div>
  );
}

export function Spinner({ className }: { className?: string }) {
  return (
    <span
      className={clsx(
        'inline-block h-3.5 w-3.5 shrink-0 rounded-full mp-spin',
        'border-2 border-current border-t-transparent',
        className,
      )}
      role="status"
      aria-label={t('ui.running')}
    />
  );
}

// ---------------------------------------------------------------------------
// Присутствие и уход
// ---------------------------------------------------------------------------

/**
 * Присутствие: элемент остаётся в разметке ещё на время ухода.
 *
 * Поверхность, которая исчезает за один кадр, читается как обрыв: человек
 * видел подсказку — и её нет. Поэтому уход занимает столько же, сколько
 * приход, а с разметки элемент снимается после.
 *
 * Для поверхностей, которые компонент рисует сам: подсказки, меню, выпадашки.
 */
export function usePresence(open: boolean, ms = 120) {
  const [phase, setPhase] = useState<'in' | 'out' | 'gone'>(open ? 'in' : 'gone');

  useEffect(() => {
    if (open) {
      setPhase('in');
      return undefined;
    }
    if (phase === 'gone') return undefined;
    setPhase('out');
    const timer = window.setTimeout(() => setPhase('gone'), ms);
    return () => window.clearTimeout(timer);
  }, [open, ms, phase]);

  return { mounted: phase !== 'gone', leaving: phase === 'out' };
}

/**
 * Уход окна: сначала гасим, потом снимаем.
 *
 * Родитель убирает окно из разметки сам, поэтому «закрыть» приходится
 * отложить: гасить будет нечего. `requestExit` гасит окно и только потом
 * выполняет действие — то, что обычно означает «окно закрыто».
 */
export function useExit(ms = 180) {
  const [closing, setClosing] = useState(false);
  const timer = useRef<number | undefined>(undefined);
  // Защёлка на ref, а не на состоянии: два нажатия в одном кадре увидели бы
  // одно и то же `closing` и запустили бы действие дважды.
  const busy = useRef(false);

  useEffect(() => () => window.clearTimeout(timer.current), []);

  const requestExit = useCallback(
    (action: () => void) => {
      if (busy.current) return;
      busy.current = true;
      setClosing(true);
      timer.current = window.setTimeout(() => {
        busy.current = false;
        setClosing(false);
        action();
      }, ms);
    },
    [ms],
  );

  return { closing, requestExit };
}

// ---------------------------------------------------------------------------
// Ввод с IME
// ---------------------------------------------------------------------------

/**
 * Идёт ли набор текста через IME.
 *
 * Во время набора Enter подтверждает кандидата, а не отправляет значение.
 * Если перехватить его в этот момент, ввод обрывается на полуслове: человек
 * выбирает иероглиф — и вместо него поле получает отправку.
 *
 * Признака два: `isComposing` (идёт составной ввод) и код 229 (браузер
 * сообщает, что Enter нажат клавишей IME — так делает Safari). Берём оба:
 * экранные клавиатуры есть не только у восточноазиатских раскладок, но и
 * у мёртвых клавиш европейских.
 */
export function isComposingEvent(event: { isComposing?: boolean; keyCode?: number }): boolean {
  return event.isComposing === true || event.keyCode === 229;
}

// ---------------------------------------------------------------------------
// Фокус в наложении
// ---------------------------------------------------------------------------

/** Что может принять фокус: поля, кнопки, ссылки и всё с явным `tabindex`. */
const FOCUSABLE =
  'a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), ' +
  'textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';

/** Открытые наложения по порядку открытия: верхнее — последнее. */
const traps: Array<RefObject<HTMLElement | null>> = [];

/** Обработчики Escape по порядку открытия: верхнее наложение — последнее. */
const escapes: Array<() => void> = [];

/**
 * Escape закрывает наложение, но только если оно верхнее.
 *
 * Окно поверх окна — обычное дело: из настроек открывается подключение службы,
 * из менеджера моделей — выбор модели. Если бы каждое слушало Escape само по
 * себе, одна клавиша закрывала бы сразу оба.
 */
export function useEscape(onEscape: () => void, active = true): void {
  const handler = useRef(onEscape);
  handler.current = onEscape;

  useEffect(() => {
    if (!active) return undefined;
    const entry = () => handler.current();
    escapes.push(entry);
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      if (escapes[escapes.length - 1] !== entry) return;
      event.preventDefault();
      entry();
    };
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('keydown', onKey);
      const at = escapes.indexOf(entry);
      if (at >= 0) escapes.splice(at, 1);
    };
  }, [active]);
}

function focusableIn(root: HTMLElement): HTMLElement[] {
  return Array.from(root.querySelectorAll<HTMLElement>(FOCUSABLE)).filter(
    // Скрытое (в свёрнутой секции, за `display: none`) фокус принять не может.
    (element) => element.getClientRects().length > 0,
  );
}

/**
 * Держит фокус внутри наложения и возвращает его туда, откуда наложение открыли.
 *
 * Без этого Tab уходит под подложку — к кнопкам ленты и вкладкам, которые
 * человек сейчас не видит, — а после закрытия фокус оказывается на `body`, и
 * к работе приходится возвращаться с начала окна.
 *
 * Хук делает три вещи:
 *
 * * при открытии переводит фокус внутрь, если его там ещё нет (на первый
 *   элемент, а если их нет — на саму карточку);
 * * заворачивает Tab и Shift+Tab по краям;
 * * при закрытии возвращает фокус на элемент, который был активен до открытия.
 *
 * Карточка должна иметь `tabIndex={-1}`: тогда она принимает фокус, когда
 * внутри нет ни одного поля.
 */
export function useFocusTrap(ref: RefObject<HTMLElement | null>, active = true): void {
  const previous = useRef<HTMLElement | null>(null);

  useEffect(() => {
    const box = ref.current;
    if (!active || !box) return undefined;

    previous.current =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;
    if (!box.contains(document.activeElement)) {
      (focusableIn(box)[0] ?? box).focus();
    }
    traps.push(ref);

    const onKey = (event: KeyboardEvent) => {
      if (event.key !== 'Tab') return;
      // Окно поверх окна: клавишами владеет верхнее, иначе нижнее утащило бы
      // фокус к себе.
      if (traps[traps.length - 1] !== ref) return;
      const items = focusableIn(box);
      if (items.length === 0) {
        event.preventDefault();
        box.focus();
        return;
      }
      const at = items.indexOf(document.activeElement as HTMLElement);
      const last = items.length - 1;
      // Снаружи карточки (`at === -1`) и на краях фокус переносим сами.
      if (event.shiftKey ? at <= 0 : at === last || at === -1) {
        event.preventDefault();
        items[event.shiftKey ? last : 0].focus();
      }
    };
    document.addEventListener('keydown', onKey);

    return () => {
      document.removeEventListener('keydown', onKey);
      const at = traps.indexOf(ref);
      if (at >= 0) traps.splice(at, 1);
      const target = previous.current;
      if (target?.isConnected) target.focus();
    };
  }, [ref, active]);
}

// ---------------------------------------------------------------------------
// Подсказки и кнопки без подписи
// ---------------------------------------------------------------------------

/** Зазор между кнопкой и подсказкой, в точках. */
const TIP_GAP = 6;

/**
 * Масштаб интерфейса: `zoom` на корне документа.
 *
 * Подсказка стоит в портале и позиционируется от окна, а длины CSS при этом
 * масштабируются вместе с корнем. Прямоугольники из `getBoundingClientRect`
 * уже учитывают масштаб, поэтому координаты для `left` и `top` делятся на
 * него.
 */
function rootZoom(): number {
  const value = Number.parseFloat(window.getComputedStyle(document.documentElement).zoom);
  return Number.isFinite(value) && value > 0 ? value : 1;
}

/**
 * Подсказка, появляющаяся при наведении.
 *
 * Раньше подсказки были системными (`title` у кнопки): они всплывали
 * мгновенно, не успевали прочитать, выглядели одинаково и не выдерживали
 * настройки Windows. Своя подсказка появляется через паузу, держит тон окна и
 * показывает ровно тот текст, который положили в компонент.
 *
 * Подсказка не заменяет `aria-label`: для программы чтения с экрана нужна
 * метка на самой кнопке, а подсказка — для глаза.
 *
 * Сама подсказка живёт в портале поверх окна, а не внутри кнопки. Внутри
 * кнопки её обрезал любой прокручиваемый предок: строки вкладок и команд
 * ленты прокручиваются по горизонтали, и подсказка либо пропадала целиком,
 * либо показывала только первую строку, а строка ленты вдобавок получала
 * вертикальную полосу прокрутки.
 */

/** Когда подсказку показывали в последний раз. */
let lastTipShownAt = 0;
/** Столько времени подсказка считается «только что показанной». */
const TIP_WARM_MS = 1500;

export function Tooltip({
  label,
  children,
  side = 'top',
  delay = 350,
  className,
  align = 'center',
  wrap = false,
  disabled = false,
  focus = true,
}: {
  label: ReactNode;
  children: ReactNode;
  side?: 'top' | 'bottom';
  delay?: number;
  /** Классы обёртки: она занимает место в потоке, и ей иногда нужны свои. */
  className?: string;
  /**
   * Где держится подсказка относительно элемента. По умолчанию — по центру;
   * `right` прижимает её к правому краю, и длинный текст у правого края
   * окна уезжает за границу, а не перекрывает кнопку.
   */
  align?: 'center' | 'right';
  /** Длинный текст переносится, а не тянется одной строкой через окно. */
  wrap?: boolean;
  /**
   * Подсказка не показывается: например, у кнопки, под которой открылось
   * меню, — иначе подсказка накрыла бы меню.
   */
  disabled?: boolean;
  /**
   * Показывать по фокусу с клавиатуры. У поля ввода подсказка по фокусу
   * только мешает: человек ставит курсор и печатает, а подсказка висит над
   * полем.
   */
  focus?: boolean;
}) {
  const [open, setOpen] = useState(false);
  // Тумблер настроек: выключенные подсказки не всплывают вовсе. Проверяется
  // здесь, а не в каждом месте: иначе выключение забывали бы поддерживать в
  // новых кнопках.
  const enabled = useHints();
  const off = disabled || !enabled;
  const timer = useRef<number | undefined>(undefined);
  // Подсказка гаснет перед уходом: исчезновение за один кадр читается как
  // обрыв.
  const { mounted, leaving } = usePresence(open, 120);
  // Якорь — кнопка, и сама подсказка: по ним считаем, куда её поставить.
  const anchor = useRef<HTMLSpanElement>(null);
  const tip = useRef<HTMLSpanElement>(null);
  // Где встала подсказка: сторона и координаты в точках корня документа.
  // Сторона — не обязательно та, что попросили: над кнопкой у шапки окна
  // места нет, и подсказка уходит под кнопку. Пусто — подсказка ещё не
  // измерена, и до первого расчёта она не видна.
  const [place, setPlace] = useState<{ side: 'top' | 'bottom'; left: number; top: number } | null>(
    null,
  );

  const show = () => {
    if (off) return;
    window.clearTimeout(timer.current);
    // Подсказку, которую только что показали, появляется сразу: человек
    // уже знает, что это за кнопка, и ждать второй раз — обидно. Пауза нужна
    // только первой подсказке, после которой человек увел мышь.
    const wait = Date.now() - lastTipShownAt < TIP_WARM_MS ? 0 : delay;
    lastTipShownAt = Date.now();
    timer.current = window.setTimeout(() => setOpen(true), wait);
  };
  const hide = () => {
    window.clearTimeout(timer.current);
    setOpen(false);
  };

  useEffect(() => () => window.clearTimeout(timer.current), []);

  // Меню открылось или подсказки выключили — подсказка гаснет сразу, а не по
  // уходу мыши.
  useEffect(() => {
    if (off) {
      window.clearTimeout(timer.current);
      setOpen(false);
    }
  }, [off]);

  // Подсказка не должна уезжать за край окна и под шапку.
  //
  // Кнопка у правого края (например, «QR» в строке состояния) — а подсказка
  // длинная: по центру кнопки она уезжала за границу окна, и человек видел
  // обрезанный текст. Считаем положение подсказки по якорю и прижимаем её к
  // границе окна.
  //
  // По вертикали места может не быть вовсе: кнопка в ленте стоит у самой
  // шапки, и подсказка над ней уезжала под шапку окна. Тогда она
  // переворачивается под кнопку, а если не помещается ни там, ни там —
  // прижимается к той стороне, где места больше.
  useLayoutEffect(() => {
    if (!open || !mounted) return;
    const fit = () => {
      const element = tip.current;
      const base = anchor.current;
      if (!element || !base) return;
      const margin = 8;
      const zoom = rootZoom();
      const box = base.getBoundingClientRect();
      const { width, height } = element.getBoundingClientRect();

      let left = align === 'right' ? box.right - width : box.left + (box.width - width) / 2;
      if (left + width > window.innerWidth - margin) left = window.innerWidth - margin - width;
      if (left < margin) left = margin;

      // Ниже шапки окна подсказке начинаться нельзя: шапка — не часть листа,
      // и подсказка под ней пропадала бы.
      const chrome = document.querySelector('[data-app-chrome="top"]');
      const ceiling = Math.max(margin, chrome?.getBoundingClientRect().bottom ?? 0);
      const roomTop = box.top - TIP_GAP - height - ceiling;
      const roomBottom = window.innerHeight - margin - (box.bottom + TIP_GAP + height);
      let nextSide = side;
      if (side === 'top' && roomTop < 0 && roomBottom >= 0) nextSide = 'bottom';
      else if (side === 'bottom' && roomBottom < 0 && roomTop >= 0) nextSide = 'top';
      // Ни одна сторона не помещается — сдвигаем подсказку в ту, где места
      // больше: над кнопкой — вниз, под кнопкой — вверх.
      const shift = nextSide === 'top' ? Math.max(0, -roomTop) : Math.min(0, roomBottom);
      const top =
        nextSide === 'top'
          ? box.top - TIP_GAP - height + shift
          : box.bottom + TIP_GAP + shift;
      // Состояние меняем только когда положение правда другое: прокрутка
      // зовёт `fit` на каждое событие, а перерисовывать кнопку под подсказкой
      // без нужды незачем.
      setPlace((current) =>
        current &&
        current.side === nextSide &&
        current.left === left / zoom &&
        current.top === top / zoom
          ? current
          : { side: nextSide, left: left / zoom, top: top / zoom },
      );
    };
    fit();
    window.addEventListener('resize', fit);
    window.addEventListener('scroll', fit, true);
    return () => {
      window.removeEventListener('resize', fit);
      window.removeEventListener('scroll', fit, true);
    };
  }, [open, mounted, label, align, side]);

  return (
    <span
      ref={anchor}
      className={clsx('relative inline-flex', className)}
      onMouseEnter={show}
      onMouseLeave={hide}
      onFocus={focus ? show : undefined}
      onBlur={focus ? hide : undefined}
    >
      {children}
      {mounted &&
        createPortal(
          <span
            ref={tip}
            role="tooltip"
            style={{
              left: place?.left ?? 0,
              top: place?.top ?? 0,
              // До первого расчёта места подсказка не видна: иначе она на
              // кадр появилась бы в углу окна.
              visibility: place ? 'visible' : 'hidden',
            }}
            className={clsx(
              // `w-max` — ширина по тексту. Без неё подсказка ужимается до
              // ширины кнопки под собой и длинный текст переносится в узкую
              // колонку.
              //
              // Ширина ограничена окном: длинный текст переносится, а не
              // обрезается краем экрана. `whitespace-normal` не портит короткие
              // подсказки — они остаются в одну строку.
              'pointer-events-none fixed z-[120] w-max whitespace-normal',
              wrap
                ? 'max-w-[min(22rem,calc(100vw-1.5rem))]'
                : 'max-w-[calc(100vw-1.5rem)]',
              'rounded-md border border-line-mid bg-overlay px-2 py-1 text-[11px] leading-snug text-secondary shadow-xl',
              leaving ? 'mp-anim-fade-out' : 'mp-anim-fade',
            )}
          >
            {label}
          </span>,
          document.body,
        )}
    </span>
  );
}

/**
 * Кнопка без подписи: значок, подсказка и — по необходимости — состояние.
 *
 * Подпись у такой кнопки обязательна: значок сам по себе ни о чём не
 * говорит, а без подсказки человек узнаёт назначение кнопки только после
 * нажатия.
 */
export function IconButton({
  icon,
  label,
  onClick,
  disabled,
  active,
  className,
  wrapperClassName,
  size = 'md',
}: {
  icon: ReactNode;
  label: string;
  onClick?: () => void;
  disabled?: boolean;
  active?: boolean;
  className?: string;
  /**
   * Классы обёртки с подсказкой. `className` попадает на саму кнопку, а она
   * лежит внутри обёртки `relative inline-flex`: `absolute` на кнопке
   * считается от этой обёртки, а не от карточки, и кнопка уезжает. Кому нужно
   * поднять кнопку из потока — вешает позиционирование сюда.
   */
  wrapperClassName?: string;
  size?: 'sm' | 'md';
}) {
  return (
    <Tooltip label={label} className={wrapperClassName}>
      <button
        type="button"
        aria-label={label}
        onClick={onClick}
        disabled={disabled}
        className={clsx(
          'inline-flex items-center justify-center rounded-md transition-colors',
          'disabled:cursor-not-allowed disabled:opacity-40',
          size === 'sm' ? 'h-6 w-6' : 'h-7 w-7',
          active ? 'bg-accent-soft text-accent-soft-fg' : 'text-muted hover:bg-raised hover:text-primary',
          className,
        )}
      >
        {icon}
      </button>
    </Tooltip>
  );
}

// ---------------------------------------------------------------------------
// Поля ввода
// ---------------------------------------------------------------------------

interface FieldProps {
  label: string;
  hint?: string;
  children: ReactNode;
  htmlFor?: string;
  className?: string;
}

/**
 * Идентификатор подсказки поля.
 *
 * Подсказку читают вместе с полем: без связи человек слышит только «Пароль» и
 * не узнаёт, чем этот пароль отличается от обычного.
 */
const FieldHintContext = createContext<string | undefined>(undefined);

export function Field({ label, hint, children, htmlFor, className }: FieldProps) {
  const hintId = useId();
  return (
    <div className={clsx('flex flex-col gap-1.5', className)}>
      {/* Подсказка — вне метки: иначе её текст попал бы в имя поля, и поле
          называлось бы «Пароль, подсказка…». */}
      <label className="flex flex-col gap-1.5" htmlFor={htmlFor}>
        <span className="text-xs font-medium text-secondary">{label}</span>
        <FieldHintContext.Provider value={hint ? hintId : undefined}>
          {children}
        </FieldHintContext.Provider>
      </label>
      {hint && (
        <span id={hintId} className="text-[11px] leading-snug text-muted">
          {hint}
        </span>
      )}
    </div>
  );
}

const INPUT_CLASS =
  'w-full rounded-lg border border-line-input bg-base px-3 py-2 text-sm text-primary ' +
  'placeholder:text-faint outline-none transition-colors focus-visible:border-accent';

export function TextInput({
  value,
  onChange,
  placeholder,
  disabled,
  type = 'text',
  className,
  monospace,
  onKeyDown,
}: {
  value: string;
  onChange: (value: string) => void;
  placeholder?: string;
  disabled?: boolean;
  type?: 'text' | 'password';
  className?: string;
  monospace?: boolean;
  /** Обработчик клавиш: отмена набора живёт здесь. */
  onKeyDown?: (event: ReactKeyboardEvent<HTMLInputElement>) => void;
}) {
  const hintId = useContext(FieldHintContext);
  return (
    <input
      type={type}
      value={value}
      disabled={disabled}
      placeholder={placeholder}
      aria-describedby={hintId}
      onChange={(event: ChangeEvent<HTMLInputElement>) => onChange(event.target.value)}
      onKeyDown={onKeyDown}
      className={clsx(INPUT_CLASS, monospace && 'font-mono', className)}
    />
  );
}

/**
 * Многострочное поле.
 *
 * Раньше таких полей в приложении было семь, и каждое было написано руками:
 * своя высота, свои отступы, свой цвет рамки. Седьмое поле, написанное иначе,
 * чем первые шесть, видно сразу — и человек решает, что приложение «сломано».
 */
export function TextArea({
  value,
  onChange,
  placeholder,
  disabled,
  rows = 4,
  className,
  monospace,
}: {
  value: string;
  onChange: (value: string) => void;
  placeholder?: string;
  disabled?: boolean;
  rows?: number;
  className?: string;
  monospace?: boolean;
}) {
  return (
    <textarea
      value={value}
      rows={rows}
      disabled={disabled}
      placeholder={placeholder}
      onChange={(event: ChangeEvent<HTMLTextAreaElement>) => onChange(event.target.value)}
      className={clsx(INPUT_CLASS, 'resize-y leading-relaxed', monospace && 'font-mono', className)}
    />
  );
}

export function NumberInput({
  value,
  onChange,
  min,
  max,
  step = 1,
  suffix,
  disabled,
}: {
  value: number;
  onChange: (value: number) => void;
  min?: number;
  max?: number;
  step?: number;
  suffix?: string;
  disabled?: boolean;
}) {
  // Набираемое живёт в поле, а наружу уходит только число из допустимого
  // диапазона. Раньше уходило всё подряд: очищенное поле — `Number('')`, то
  // есть 0, и React тут же вписывал «0» обратно — кегль 14 набирался как
  // «014», а пустой кегль уходил в ядро нулём.
  const [draft, setDraft] = useState<string | null>(null);
  const fits = (number: number) =>
    Number.isFinite(number) && (min === undefined || number >= min) && (max === undefined || number <= max);
  return (
    <div className="relative">
      <input
        type="number"
        value={draft ?? (Number.isFinite(value) ? value : '')}
        min={min}
        max={max}
        step={step}
        disabled={disabled}
        onChange={(event) => {
          const raw = event.target.value;
          setDraft(raw);
          const parsed = Number(raw);
          if (raw.trim() !== '' && fits(parsed)) onChange(parsed);
        }}
        onBlur={() => {
          // Ушли из поля — значит, набор окончен: пустое возвращается к
          // прежнему, лишнее прижимается к краю диапазона.
          if (draft === null) return;
          const parsed = Number(draft);
          if (draft.trim() !== '' && Number.isFinite(parsed)) {
            const clamped = Math.min(max ?? Infinity, Math.max(min ?? -Infinity, parsed));
            if (clamped !== value) onChange(clamped);
          }
          setDraft(null);
        }}
        // Колесо над полем в фокусе Chromium понимает как «прибавить»: кегль
        // водяного знака уползал с 48 на 46, пока человек листал панель.
        // Поле отпускает фокус — колесо снова листает.
        onWheel={(event) => {
          if (document.activeElement === event.currentTarget) event.currentTarget.blur();
        }}
        className={clsx(INPUT_CLASS, suffix && 'pr-12')}
      />
      {suffix && (
        <span className="pointer-events-none absolute right-3 top-1/2 -translate-y-1/2 text-xs text-muted">
          {suffix}
        </span>
      )}
    </div>
  );
}

/**
 * Ползунок: нативный `input[type=range]`.
 *
 * Нативный элемент — чтобы остались клавиатура, перетаскивание и чтение с
 * экрана. `aria-valuetext` говорит настоящее значение («2 МБ»), а не номер
 * деления: у ползунка с логарифмической шкалой деления ничего не означают.
 */
export function Slider({
  value,
  onChange,
  min = 0,
  max = 100,
  step = 1,
  valueText,
  label,
  disabled,
  className,
}: {
  value: number;
  onChange: (value: number) => void;
  min?: number;
  max?: number;
  step?: number;
  /** Что показывать вместо числа: «2 МБ». */
  valueText?: string;
  /** Доступное имя ползунка. */
  label?: string;
  disabled?: boolean;
  className?: string;
}) {
  const progress = max > min ? ((value - min) / (max - min)) * 100 : 0;
  return (
    <input
      type="range"
      aria-label={label}
      aria-valuetext={valueText}
      value={value}
      min={min}
      max={max}
      step={step}
      disabled={disabled}
      onChange={(event) => onChange(Number(event.target.value))}
      // Доля заполнения — по положению, а не по значению: у логарифмической
      // шкалы значение и положение не совпадают.
      style={
        {
          '--slider-progress': `${Math.min(100, Math.max(0, progress))}%`,
        } as CSSProperties
      }
      className={clsx('mp-slider', className)}
    />
  );
}

export function Select<T extends string>({
  value,
  onChange,
  options,
  disabled,
}: {
  value: T;
  onChange: (value: T) => void;
  options: { value: T; label: string }[];
  disabled?: boolean;
}) {
  return (
    <Dropdown
      value={value}
      onChange={onChange}
      options={options}
      disabled={disabled}
      className={clsx(INPUT_CLASS, 'flex cursor-pointer items-center gap-2 text-left disabled:cursor-not-allowed disabled:opacity-50')}
    />
  );
}

/** Открыть список с клавиатуры (Ctrl+D) — фокус на кнопку, затем раскрыть. */
export function openDropdown(button: HTMLButtonElement | null) {
  if (!button) return;
  button.focus();
  if (button.getAttribute('aria-expanded') !== 'true') button.click();
}

/** Пункт выпадающего списка. */
export interface DropdownOption<T extends string> {
  value: T;
  label: string;
  /** Пояснение под пунктом: что означает этот вариант. */
  hint?: string;
  /** Подпись группы: пункт открывает новую группу, как `<optgroup>`. */
  group?: string;
  /** Свой вид пункта — например, название шрифта, написанное им самим. */
  style?: CSSProperties;
}

/**
 * Выпадающий список — свой, а не `<select>`.
 *
 * Родной список WebView2 рисует системным окном: белый фон, серая подсветка,
 * без скругления — посреди тёмного приложения. Стилизовать его нельзя, а
 * `color-scheme: dark` даёт лишь тёмно-серое окно Windows. Поэтому список свой,
 * с видом контекстного меню, и один на всё приложение: `Select` в окнах
 * инструментов, печати и сканера, шрифт и кегль в панели текста.
 *
 * Что в нём неочевидно:
 *
 * * **Список — в портале**, иначе его обрезала бы лента или плавающая панель
 *   над рамкой. Для щелчков «мимо» он поэтому снаружи всего, и тот, кто
 *   закрывается по щелчку мимо (поле ввода на листе), узнаёт его по
 *   `data-floating-list`.
 * * **Нажатие на пункт гасится** (`pointerdown` → `preventDefault`): фокус
 *   остаётся там, где был. Курсор не уходит из набираемого текста, а
 *   всплывающая карточка, которая закрывается по `mousedown` снаружи, его не
 *   получает вовсе.
 * * **Выбор шлёт `change` с кнопки**, как `<select>`: по нему поле ввода
 *   возвращает себе курсор. И шлёт его даже на прежнее значение — у родного
 *   списка повторный выбор текущего кегля молчал, и курсор оставался в списке.
 * * **Клавиши открытого списка дальше не идут**: Home и End иначе листали бы
 *   документ, а Escape выключал бы редактор.
 */
export function Dropdown<T extends string>({
  value,
  onChange,
  options,
  disabled,
  className,
  style,
  ariaLabel,
  title,
  triggerRef,
  panel,
  keepOpenOn,
  children,
}: {
  value: T;
  onChange: (value: T) => void;
  options: DropdownOption<T>[];
  disabled?: boolean;
  className?: string;
  style?: CSSProperties;
  ariaLabel?: string;
  title?: string;
  /** Кнопка списка — чтобы сочетание (Ctrl+D) могло его открыть. */
  triggerRef?: RefObject<HTMLButtonElement | null>;
  /**
   * Содержимое под пунктами списка: поля, тумблер, рамка.
   *
   * Список в приложении — не только выбор из готового: иногда его надо
   * дополнить тем, что выбрать нельзя, а задать руками. Такое лежит под
   * пунктами и не занимает само окно настройки.
   */
  panel?: ReactNode;
  /**
   * Пункт, после которого список остаётся открытым.
   *
   * Нужен там, где выбор не заканчивает работу: выбрал «Настраиваемые» — и
   * под пунктами появились поля, которые надо заполнить дальше.
   */
  keepOpenOn?: (value: T) => boolean;
  /** Содержимое кнопки; по умолчанию — подпись выбранного и стрелка. */
  children?: ReactNode;
}) {
  const ownTrigger = useRef<HTMLButtonElement>(null);
  const trigger = triggerRef ?? ownTrigger;
  const list = useRef<HTMLDivElement>(null);
  const listId = useId();
  const [open, setOpen] = useState(false);
  const [active, setActive] = useState(-1);
  const [place, setPlace] = useState<{ left: number; top: number; minWidth: number; maxHeight: number; up: boolean }>();
  // Список гаснет перед уходом. Позиция при этом остаётся прежней: список
  // стоит в портале по координатам кнопки и не должен уезжать, пока гаснет.
  const { mounted, leaving } = usePresence(open, 120);
  const typed = useRef({ text: '', at: 0 });
  // Прокрутка к пункту: при открытии — выбранный в середину, дальше — ровно
  // настолько, чтобы активный был виден.
  const scrollMode = useRef<ScrollLogicalPosition>('center');
  const selected = options.findIndex((option) => option.value === value);
  const current = selected >= 0 ? options[selected] : undefined;

  const openList = (start = selected >= 0 ? selected : 0) => {
    const element = trigger.current;
    if (!element || disabled) return;
    const rect = element.getBoundingClientRect();
    const below = window.innerHeight - rect.bottom - 8;
    const above = rect.top - 8;
    const up = below < 200 && above > below;
    setPlace({
      left: rect.left,
      top: up ? rect.top - 4 : rect.bottom + 4,
      minWidth: rect.width,
      maxHeight: Math.min(320, up ? above : below),
      up,
    });
    scrollMode.current = 'center';
    setActive(start);
    setOpen(true);
  };

  const choose = (index: number) => {
    const option = options[index];
    if (!option) return;
    onChange(option.value);
    trigger.current?.dispatchEvent(new Event('change', { bubbles: true }));
    // Некоторые пункты не закрывают список: выбрал «Настраиваемые» — и сразу
    // видно поля, а закрыть список значило бы спрятать то, что только что
    // выбрал.
    if (!keepOpenOn?.(option.value)) setOpen(false);
  };

  const move = (to: number) => {
    scrollMode.current = 'nearest';
    setActive(Math.max(0, Math.min(options.length - 1, to)));
  };

  // Поиск по первым буквам, как у `<select>`: «Ti» — Times New Roman, та же
  // буква ещё раз — следующий пункт на неё.
  const jump = (letter: string) => {
    const now = Date.now();
    const text = (now - typed.current.at < 700 ? typed.current.text : '') + letter.toLowerCase();
    typed.current = { text, at: now };
    const from = active < 0 ? 0 : active;
    const repeat = text.length > 1 && [...text].every((char) => char === text[0]);
    const needle = repeat ? text[0] : text;
    const offset = needle.length === 1 ? 1 : 0;
    for (let step = 0; step < options.length; step += 1) {
      const index = (from + offset + step) % options.length;
      if (options[index].label.toLowerCase().startsWith(needle)) {
        move(index);
        return index;
      }
    }
    return -1;
  };

  const onKeyDown = (event: React.KeyboardEvent) => {
    const key = event.key;
    const letter = key.length === 1 && !event.ctrlKey && !event.metaKey && !event.altKey;
    const typing = Date.now() - typed.current.at < 700;
    let handled = true;
    if (!open) {
      if (['ArrowDown', 'ArrowUp', 'Enter', 'F4', ' '].includes(key)) openList();
      else if (letter) {
        openList();
        jump(key);
      } else handled = false;
    } else if (key === ' ' && typing) {
      jump(key);
    } else if (key === 'ArrowDown' && !event.altKey) move(active + 1);
    else if (key === 'ArrowUp' && !event.altKey) move(active - 1);
    else if (key === 'PageDown') move(active + 8);
    else if (key === 'PageUp') move(active - 8);
    else if (key === 'Home') move(0);
    else if (key === 'End') move(options.length - 1);
    else if (key === 'Enter' || key === ' ' || (event.altKey && key === 'ArrowUp')) choose(active);
    else if (key === 'Escape' || key === 'F4' || (event.altKey && key === 'ArrowDown')) setOpen(false);
    else if (key === 'Tab') {
      setOpen(false);
      handled = false;
    } else if (letter) jump(key);
    else handled = false;
    if (handled) {
      event.preventDefault();
      event.stopPropagation();
    }
  };

  // Закрыть по щелчку мимо, прокрутке снаружи и смене размера окна: список
  // стоит в портале по координатам кнопки и от неё не поедет.
  useEffect(() => {
    if (!open) return;
    const inside = (target: EventTarget | null) =>
      target instanceof Node && (list.current?.contains(target) || trigger.current?.contains(target));
    const onDown = (event: PointerEvent) => {
      if (!inside(event.target)) setOpen(false);
    };
    const onScroll = (event: Event) => {
      if (!(event.target instanceof Node && list.current?.contains(event.target))) setOpen(false);
    };
    const onLeave = () => setOpen(false);
    // Фаза перехвата: поле ввода на листе гасит щелчок мимо ещё на окне.
    window.addEventListener('pointerdown', onDown, true);
    window.addEventListener('scroll', onScroll, true);
    window.addEventListener('resize', onLeave);
    window.addEventListener('blur', onLeave);
    return () => {
      window.removeEventListener('pointerdown', onDown, true);
      window.removeEventListener('scroll', onScroll, true);
      window.removeEventListener('resize', onLeave);
      window.removeEventListener('blur', onLeave);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);

  // Длинный список (полсотни установленных шрифтов) не должен уходить за
  // правый край окна, а активный пункт — за край прокрутки.
  useLayoutEffect(() => {
    const element = list.current;
    if (!open || !element || !place) return;
    const width = element.offsetWidth;
    if (place.left + width > window.innerWidth - 8) {
      element.style.left = `${Math.max(8, window.innerWidth - 8 - width)}px`;
    }
    element
      .querySelector<HTMLElement>(`[data-index="${active}"]`)
      ?.scrollIntoView({ block: scrollMode.current });
  }, [open, place, active]);

  return (
    <>
      {title ? (
        <Tooltip label={title}>
          <button
            ref={trigger}
            type="button"
            role="combobox"
            aria-haspopup="listbox"
            aria-expanded={open}
            aria-controls={open ? listId : undefined}
            aria-activedescendant={open && active >= 0 ? `${listId}-${active}` : undefined}
            aria-label={ariaLabel}
            disabled={disabled}
            onClick={() => (open ? setOpen(false) : openList())}
            onKeyDown={onKeyDown}
            className={className}
            style={style}
          >
            {children ?? (
              <>
                <span className="min-w-0 flex-1 truncate" style={current?.style}>
                  {current?.label ?? ''}
                </span>
                <ChevronDown className="h-3.5 w-3.5 shrink-0 text-muted" />
              </>
            )}
          </button>
        </Tooltip>
      ) : (
        <button
          ref={trigger}
          type="button"
          role="combobox"
          aria-haspopup="listbox"
          aria-expanded={open}
          aria-controls={open ? listId : undefined}
          aria-activedescendant={open && active >= 0 ? `${listId}-${active}` : undefined}
          aria-label={ariaLabel}
          disabled={disabled}
          onClick={() => (open ? setOpen(false) : openList())}
          onKeyDown={onKeyDown}
          className={className}
          style={style}
        >
          {children ?? (
            <>
              <span className="min-w-0 flex-1 truncate" style={current?.style}>
                {current?.label ?? ''}
              </span>
              <ChevronDown className="h-3.5 w-3.5 shrink-0 text-muted" />
            </>
          )}
        </button>
      )}
      {mounted &&
        place &&
        createPortal(
          <div
            ref={list}
            id={listId}
            role="listbox"
            data-floating-list=""
            style={{
              left: place.left,
              minWidth: place.minWidth,
              maxHeight: place.maxHeight,
              ...(place.up ? { bottom: window.innerHeight - place.top } : { top: place.top }),
            }}
            className={clsx(
              'fixed z-[100] max-w-[min(28rem,calc(100vw-16px))] overflow-y-auto overscroll-contain rounded-lg border border-line-mid bg-base py-1 shadow-2xl',
              leaving ? 'mp-anim-fade-out' : 'mp-anim-fade',
            )}
          >
            {options.map((option, index) => (
              <Fragment key={option.value}>
                {option.group && (
                  <div className="px-3 pb-0.5 pt-1.5 text-[10px] font-semibold uppercase tracking-wider text-muted">
                    {option.group}
                  </div>
                )}
                <div
                  id={`${listId}-${index}`}
                  data-index={index}
                  role="option"
                  aria-selected={index === selected}
                  onPointerDown={(event) => event.preventDefault()}
                  onMouseMove={() => index !== active && setActive(index)}
                  onClick={() => choose(index)}
                  className={clsx(
                    'flex cursor-pointer items-center gap-2 px-3 py-1.5 text-xs',
                    option.hint ? 'items-start whitespace-normal' : 'whitespace-nowrap',
                    index === active ? 'bg-panel text-primary' : 'text-primary',
                    index === selected && 'font-semibold text-accent-soft-fg',
                  )}
                >
                  <Check
                    className={clsx(
                      'mt-0.5 h-3 w-3 shrink-0',
                      option.hint ? '' : 'mt-0',
                      index === selected ? 'text-accent-soft-fg' : 'invisible',
                    )}
                  />
                  <span className="min-w-0">
                    <span style={option.style}>{option.label}</span>
                    {option.hint && (
                      <span className="mt-0.5 block text-[11px] font-normal text-muted">
                        {option.hint}
                      </span>
                    )}
                  </span>
                </div>
              </Fragment>
            ))}
            {panel && (
              <div className="border-t border-line px-3 py-2.5">{panel}</div>
            )}
          </div>,
          document.body,
        )}
    </>
  );
}

export function Checkbox({
  checked,
  onChange,
  label,
  hint,
  disabled,
}: {
  checked: boolean;
  onChange: (checked: boolean) => void;
  label: string;
  hint?: string;
  disabled?: boolean;
}) {
  const id = useId();
  return (
    <div className="flex items-start gap-2.5">
      <input
        id={id}
        type="checkbox"
        checked={checked}
        disabled={disabled}
        onChange={(event) => onChange(event.target.checked)}
        className="mt-0.5 h-4 w-4 shrink-0 cursor-pointer accent-accent-strong"
      />
      <label htmlFor={id} className="cursor-pointer select-none">
        <span className="text-sm text-primary">{label}</span>
        {hint && <span className="block text-[11px] leading-snug text-muted">{hint}</span>}
      </label>
    </div>
  );
}

/**
 * Тумблер — тот же флажок, но с положением «включено» на виду.
 *
 * Отличается от [`Checkbox`] не видом, а применением: флажок ставят в списке,
 * где важно «отмечено или нет», а тумблер — там, где настройка **действует
 * прямо сейчас** и её включают-выключают на ходу. В сканере это автозахват
 * границ, автовращение и выравнивание строк: каждый переключатель немедленно
 * меняет то, что человек видит на листе.
 *
 * Собран на настоящем `input[type=checkbox]`: тумблер, нарисованный из `div`,
 * теряет всё разом — фокус с клавиатуры, пробел, чтение экранными дикторами и
 * связь с подписью.
 */
export function Switch({
  checked,
  onChange,
  label,
  hint,
  disabled,
}: {
  checked: boolean;
  onChange: (checked: boolean) => void;
  label: string;
  hint?: string;
  disabled?: boolean;
}) {
  const id = useId();
  return (
    <div className={clsx('flex items-start gap-2.5', disabled && 'opacity-50')}>
      <label
        htmlFor={id}
        className={clsx(
          'relative mt-0.5 inline-flex h-4 w-7 shrink-0 items-center rounded-full transition-colors',
          disabled ? 'cursor-not-allowed' : 'cursor-pointer',
          checked ? 'bg-accent-strong' : 'bg-raised',
        )}
      >
        <input
          id={id}
          type="checkbox"
          checked={checked}
          disabled={disabled}
          onChange={(event) => onChange(event.target.checked)}
          // Прозрачный, но настоящий: рамка фокуса рисуется по соседству
          // через `peer`, а нажатия и клавиатура достаются самому полю.
          className="peer absolute inset-0 cursor-inherit opacity-0"
        />
        <span
          className={clsx(
            'pointer-events-none ml-0.5 h-3 w-3 rounded-full bg-white shadow transition-transform',
            checked && 'translate-x-3',
          )}
        />
        <span className="pointer-events-none absolute -inset-1 rounded-full ring-accent peer-focus-visible:ring-2" />
      </label>
      <label htmlFor={id} className={clsx('select-none', !disabled && 'cursor-pointer')}>
        <span className="text-sm text-primary">{label}</span>
        {hint && <span className="block text-[11px] leading-snug text-muted">{hint}</span>}
      </label>
    </div>
  );
}

export function ColorInput({
  value,
  onChange,
  label,
}: {
  value: string;
  onChange: (value: string) => void;
  label: string;
}) {
  return (
    <Field label={label}>
      <div className="flex items-center gap-2">
        <input
          type="color"
          value={value}
          onChange={(event) => onChange(event.target.value)}
          className="h-9 w-12 shrink-0 cursor-pointer rounded-lg border border-line-input bg-base p-1"
        />
        <TextInput value={value} onChange={onChange} monospace />
      </div>
    </Field>
  );
}

/** Переключатель из нескольких взаимоисключающих вариантов. */
export function Segmented<T extends string>({
  value,
  onChange,
  options,
  size = 'md',
  ariaLabel,
}: {
  value: T;
  onChange: (value: T) => void;
  options: { value: T; label: string; hint?: string }[];
  /**
   * Доступное имя группы.
   *
   * Переключатель объявляется как группа радиокнопок, а имя ей даёт только
   * `aria-label`: видимая подпись рядом (заголовок раздела, поле) экранным
   * читалкам не достаётся, и без имени группа звучит как «радиокнопка».
   */
  ariaLabel?: string;
  /**
   * Компактный вид — для строки вкладок ленты. Обычный переключатель выше
   * строки вкладок, а лента от этого меняла бы высоту: чип и кнопки стоят
   * рядом, и прыжок ленты виден сразу.
   */
  size?: 'sm' | 'md';
}) {
  const group = useRef<HTMLDivElement>(null);
  // Подсказка поля, если переключатель стоит внутри `Field`.
  const hintId = useContext(FieldHintContext);
  // Варианты — радиокнопки: выбранный объявляется, а стрелки переключают его и
  // переводят фокус. В порядке фокуса остаётся один вариант — выбранный.
  const selected = options.findIndex((option) => option.value === value);

  const onKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    if (options.length === 0) return;
    const at = Math.max(selected, 0);
    const last = options.length - 1;
    const next =
      event.key === 'ArrowRight' || event.key === 'ArrowDown'
        ? (at + 1) % options.length
        : event.key === 'ArrowLeft' || event.key === 'ArrowUp'
          ? (at - 1 + options.length) % options.length
          : event.key === 'Home'
            ? 0
            : event.key === 'End'
              ? last
              : -1;
    if (next < 0) return;
    event.preventDefault();
    onChange(options[next].value);
    group.current?.querySelectorAll<HTMLElement>('[role="radio"]')[next]?.focus();
  };

  return (
    <div
      ref={group}
      role="radiogroup"
      aria-label={ariaLabel}
      aria-describedby={hintId}
      onKeyDown={onKeyDown}
      className={clsx(
        'flex flex-wrap gap-1 rounded-lg border border-line-input bg-base',
        size === 'sm' ? 'p-0.5' : 'p-1',
      )}
    >
      {options.map((option, index) => {
        const button = (
          <button
            type="button"
            role="radio"
            aria-checked={value === option.value}
            tabIndex={index === selected || (selected === -1 && index === 0) ? 0 : -1}
            onClick={() => onChange(option.value)}
            className={clsx(
              'w-full whitespace-nowrap rounded-md font-medium transition-colors',
              size === 'sm' ? 'px-2 py-0.5 text-[11px]' : 'px-3 py-1.5 text-xs',
              value === option.value
                ? 'bg-accent-fill text-accent-fg'
                : 'text-secondary hover:bg-panel hover:text-primary',
            )}
          >
            {option.label}
          </button>
        );
        // Подсказка сегмента — общая: у варианта с пояснением она и объясняет,
        // что за ним стоит. Обёртка делит строку поровну, как и сама кнопка.
        if (!option.hint) return <span key={option.value} className="flex-1">{button}</span>;
        return (
          <Tooltip key={option.value} label={option.hint} className="flex-1">
            {button}
          </Tooltip>
        );
      })}
    </div>
  );
}

/** Выбор одного из девяти положений на странице. */
export function AnchorPicker({
  value,
  onChange,
}: {
  value: string;
  onChange: (value: string) => void;
}) {
  const grid = [
    ['top-left', 'top-center', 'top-right'],
    ['middle-left', 'center', 'middle-right'],
    ['bottom-left', 'bottom-center', 'bottom-right'],
  ];
  return (
    <div className="inline-grid grid-cols-3 gap-1 rounded-lg border border-line-input bg-base p-1.5">
      {grid.flat().map((position) => (
        <button
          key={position}
          type="button"
          aria-label={position}
          onClick={() => onChange(position)}
          className={clsx(
            'h-7 w-9 rounded transition-colors',
            value === position
              ? 'bg-accent-strong'
              : 'bg-panel hover:bg-raised',
          )}
        >
          <span
            className={clsx(
              'mx-auto block h-1.5 w-1.5 rounded-full',
              value === position ? 'bg-white' : 'bg-raised',
            )}
          />
        </button>
      ))}
    </div>
  );
}

/**
 * Выезд колонки: ширина анимируется, а содержимое живёт до конца ухода.
 *
 * Все боковые колонки приложения — левая полоса, панель инструмента и
 * «Свойства» — появляются и уходят одинаково: колонка едет по шкале, а
 * содержимое снимается с разметки, когда уход кончился. Раньше колонка
 * инструмента выезжала, а две другие возникали рывком: лист при этом
 * дёргался, и страница прыгала.
 *
 * `value` — что показывать (`null` — закрыто). `shown` — последнее
 * значение: по нему колонка доезжает, `visible` — едет ли она сейчас.
 */
export function useSlide<T>(value: T | null, ms = 180) {
  const [shown, setShown] = useState<T | null>(value);
  const [visible, setVisible] = useState(value !== null);

  useEffect(() => {
    if (value !== null) {
      setShown(value);
      // Раскрываем через два кадра: нулевая ширина должна не просто попасть
      // в стиль, но и быть нарисована.
      //
      // Один кадр не годится: `requestAnimationFrame` срабатывает до
      // отрисовки, поэтому браузер успевает увидеть только конечное
      // значение, и переходу не от чего отталкиваться — колонка возникает
      // сразу целиком. Второй кадр даёт время нарисовать пустую колонку:
      // с неё и начинается движение.
      let inner = 0;
      const frame = requestAnimationFrame(() => {
        inner = requestAnimationFrame(() => setVisible(true));
      });
      return () => {
        cancelAnimationFrame(frame);
        cancelAnimationFrame(inner);
      };
    }
    setVisible(false);
    const timer = window.setTimeout(() => setShown(null), ms);
    return () => window.clearTimeout(timer);
  }, [value, ms]);

  return { shown, visible };
}

// ---------------------------------------------------------------------------
// Контейнеры
// ---------------------------------------------------------------------------

/**
 * Ширина панели инструмента: границы и где она живёт.
 *
 * Панель занимает колонку рядом с листом, и на маленьком экране эта колонка
 * съедала почти половину окна — сжимать приходилось всё окно целиком. Теперь
 * у панели есть тянулка, как у левой полосы, а выбранная ширина помнится
 * между запусками: это привычка окна, а не настройка из окна настроек.
 */
const PANEL_WIDTH_KEY = 'marinpdf.panel-width.v1';
const PANEL_MIN = 280;
const PANEL_MAX = 640;
/**
 * Ширина, которую просит инструмент: широкая шторка и обычная.
 *
 * Широкая — 520, а не 416: в «Скрыть данные» подписи в две колонки обрезались,
 * а список того, что искать, занимал полпанели. Минимальное окно — 1024, так
 * что предел тянулки (640) вместе с полосой слева в него помещается, а лист
 * сжимается, но не выдавливает панель за окно.
 */
const PANEL_WIDE = 520;
const PANEL_PLAIN = 320;

const clampPanelWidth = (width: number) =>
  Math.round(Math.min(PANEL_MAX, Math.max(PANEL_MIN, width)));

/** Ширина, которую человек поставил сам. Пусто — ещё не ставил. */
function loadPanelWidth(): number | null {
  try {
    const value = Number(window.localStorage.getItem(PANEL_WIDTH_KEY));
    return Number.isFinite(value) && value > 0 ? clampPanelWidth(value) : null;
  } catch {
    return null;
  }
}

function savePanelWidth(width: number) {
  try {
    window.localStorage.setItem(PANEL_WIDTH_KEY, String(clampPanelWidth(width)));
  } catch {
    // Хранилище может быть недоступно — тогда ширина просто не запомнится.
  }
}

/**
 * Панель инструмента — выдвижная шторка справа.
 *
 * Раньше это было модальное окно по центру, и оно мешало собственной работе:
 * почти каждый инструмент просит указать страницы, а страницы в этот момент
 * закрыты затемнением. Шторка занимает свою колонку рядом с документом —
 * ровно как «Свойства», — поэтому диапазон видно, миниатюры под рукой, а
 * результат заметен сразу.
 *
 * `wide` даёт шторке запас ширины: он нужен там, где внутри сетка миниатюр
 * или список файлов, а не пара полей. Это стартовая ширина — тянулкой её
 * можно поменять, и тогда выбор человека помнитcя для всех инструментов.
 */
export function Panel({
  title,
  description,
  icon,
  children,
  footer,
  error,
  progress,
  onClose,
  wide,
}: {
  title: string;
  description?: string;
  /** Значок инструмента в шапке — тот же, что на кнопке ленты. */
  icon?: ReactNode;
  children: ReactNode;
  footer?: ReactNode;
  /**
   * Ошибка операции.
   *
   * Показывается здесь, а не только во всплывающем уведомлении: уведомление
   * живёт четыре-десять секунд и уезжает, а панель остаётся открытой — и
   * человек видит, что операция не вышла, прямо там, где он её запускал.
   */
  error?: { message: string; hint?: string; action?: { label: string; href: string } } | null;
  /** Ход операции: подпись и доля от 0 до 1. */
  progress?: { value: number; label?: string } | null;
  onClose: () => void;
  wide?: boolean;
}) {
  const wanted = wide ? PANEL_WIDE : PANEL_PLAIN;
  // Стартовая ширина — та, что просит инструмент; поставленная человеком
  // перебивает её и помнится для всех инструментов.
  const [width, setWidth] = useState(() => loadPanelWidth() ?? wanted);
  const drag = useRef<{ startX: number; startWidth: number } | null>(null);
  const [resizing, setResizing] = useState(false);
  const body = useRef<HTMLElement>(null);

  // Escape закрывает панель — привычное поведение для любого окна.
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'Escape') onClose();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [onClose]);

  // Фокус в панели: при открытии он уходит внутрь, при закрытии — возвращается
  // туда, откуда панель открыли. Иначе клавиатура остаётся на ленте, а человек
  // слышит про поле, которого не видит.
  useEffect(() => {
    const opener = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const first = body.current?.querySelector<HTMLElement>(
      'button, [href], input, select, textarea, [tabindex]:not([tabindex="-1"])',
    );
    (first ?? body.current)?.focus();
    return () => {
      if (opener?.isConnected) opener.focus();
    };
  }, []);

  // Шторка сообщает свою ширину уведомлениям: правый нижний угол окна занимает
  // её подвал с кнопкой главного действия, и всплывашка в этом углу накрыла бы
  // кнопку и перехватила щелчок. Уведомления читают переменную и встают слева
  // от шторки (см. `Notices` в `Shell.tsx`).
  //
  // Переменная живёт на корне, только пока панель на экране: сняли панель —
  // вернули угол. Мерять шторку со стороны уведомлений нельзя: наблюдатель
  // размеров срабатывает и тогда, когда панель уже сняли с разметки, а
  // прямоугольник у неё в этот миг нулевой — стопка уезжала за левый край.
  useLayoutEffect(() => {
    const root = document.documentElement;
    root.style.setProperty('--mp-panel-width', `${width}px`);
    return () => {
      root.style.removeProperty('--mp-panel-width');
    };
  }, [width]);

  const onResizeDown = (event: React.PointerEvent<HTMLDivElement>) => {
    event.preventDefault();
    (event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
    drag.current = { startX: event.clientX, startWidth: width };
    setResizing(true);
  };

  const onResizeMove = (event: React.PointerEvent<HTMLDivElement>) => {
    const state = drag.current;
    if (!state) return;
    // Панель справа от шва: тянем влево — она шире.
    setWidth(clampPanelWidth(state.startWidth + (state.startX - event.clientX)));
  };

  const onResizeEnd = (event: React.PointerEvent<HTMLDivElement>) => {
    const state = drag.current;
    drag.current = null;
    setResizing(false);
    if (!state) return;
    const final = clampPanelWidth(state.startWidth + (state.startX - event.clientX));
    setWidth(final);
    savePanelWidth(final);
  };

  // Домой и двойным щелчком — к ширине, которую просит инструмент: человек
  // вернул всё как было.
  const resetWidth = () => {
    setWidth(wanted);
    try {
      window.localStorage.removeItem(PANEL_WIDTH_KEY);
    } catch {
      // Не сохранилось — переживём.
    }
  };

  const onResizeKey = (event: React.KeyboardEvent<HTMLDivElement>) => {
    const step = event.shiftKey ? 64 : 16;
    if (event.key === 'ArrowLeft' || event.key === 'ArrowRight') {
      const next = clampPanelWidth(width + (event.key === 'ArrowLeft' ? step : -step));
      setWidth(next);
      savePanelWidth(next);
    } else if (event.key === 'Home') {
      resetWidth();
    } else return;
    event.preventDefault();
  };

  return (
    <aside
      ref={body}
      role="dialog"
      aria-label={title}
      // Панель принимает фокус и сама: внутри может не оказаться ни одного поля.
      tabIndex={-1}
      style={{ width }}
      className="mp-anim-fade relative flex shrink-0 flex-col border-l border-line bg-panel"
    >
      {/* Тянулка ширины — на шве с листом, как у левой полосы. Слева от шва
          тянем — панель шире. */}
      <div
        role="separator"
        aria-orientation="vertical"
        aria-label={t('ui.panelWidth.label')}
        aria-valuemin={PANEL_MIN}
        aria-valuemax={PANEL_MAX}
        aria-valuenow={width}
        tabIndex={0}
        title={t('ui.panelWidth.hint')}
        onPointerDown={onResizeDown}
        onPointerMove={onResizeMove}
        onPointerUp={onResizeEnd}
        onPointerCancel={onResizeEnd}
        onDoubleClick={resetWidth}
        onKeyDown={onResizeKey}
        className={clsx(
          'absolute inset-y-0 -left-[3px] z-20 w-[5px] cursor-col-resize touch-none transition-colors',
          'hover:bg-accent/50 focus-visible:bg-accent/50 focus-visible:outline-none',
          resizing && 'bg-accent/60',
        )}
      />
      <header className="flex shrink-0 items-start gap-2.5 border-b border-line px-3 py-2.5">
        {icon && (
          <span className="mt-0.5 flex h-6 w-6 shrink-0 items-center justify-center rounded-md bg-accent-soft text-accent-soft-fg">
            {icon}
          </span>
        )}
        <div className="min-w-0 flex-1">
          <h2 className="truncate text-[13px] font-semibold text-primary">{title}</h2>
          {description && (
            <p className="mt-0.5 text-[11px] leading-relaxed text-muted">{description}</p>
          )}
        </div>
        <button
          type="button"
          onClick={onClose}
          aria-label={t('ui.close')}
          className="shrink-0 rounded p-1 text-muted transition-colors hover:bg-raised hover:text-primary"
        >
          <X className="h-3.5 w-3.5" />
        </button>
      </header>

      <div className="flex-1 space-y-3 overflow-y-auto overscroll-contain px-3 py-3">
        {children}
        {progress && (
          <ProgressBar value={progress.value} label={progress.label} />
        )}
        {error && (
          <Callout kind="danger" title={t('ui.failed')}>
            <p>{error.message}</p>
            {error.hint && <p className="mt-1 opacity-80">{error.hint}</p>}
            {error.action && (
              <a
                href={error.action.href}
                target="_blank"
                rel="noreferrer"
                className="mt-1.5 inline-block font-medium underline underline-offset-2"
              >
                {error.action.label}
              </a>
            )}
          </Callout>
        )}
      </div>

      {/* Перенос в подвале обязателен: панель узкая (26rem), а у иных
          инструментов там три-четыре действия. Без переноса они не сжимались,
          а выезжали за край — подписи обрезались, крайняя кнопка уходила из
          видимости. */}
      {footer && (
        <footer className="flex shrink-0 flex-wrap items-center justify-end gap-2 border-t border-line px-3 py-2.5">
          {footer}
        </footer>
      )}
    </aside>
  );
}

/**
 * Окно поверх листа.
 *
 * Раньше у каждого окна была своя подложка, своя рамка и своя кнопка закрытия —
 * и они отличались оттенком, отступом и начертанием. Теперь рамка одна:
 * подложка, карточка, шапка со значком, тело и подвал. Различаются только
 * содержимое и ширина.
 *
 * Клавиша Escape закрывает окно — как в любом диалоге, — а щелчок мимо
 * считается отказом: `dismissOnBackdrop` решает, что именно считать отказом
 * в конкретном окне.
 *
 * Окно — нативный `<dialog>`, а не div с ловушкой фокуса поверх страницы.
 * Браузер даёт задарку: верхний слой (окно поверх всего, где бы в дереве
 * оно ни стояло), недоступность остальной страницы, ловушку фокуса, Escape
 * и возврат фокуса на кнопку, которая окно открыла. Своими руками это
 * означало бы ещё и `aria-modal`, `inert` и возврат фокуса — и всё это
 * пришлось бы чинить после каждой правки. Здесь карточка прежняя: та же
 * рамка, та же анимация, тот же подвал с кнопками.
 */
export function Dialog({
  title,
  description,
  icon,
  iconTone = 'accent',
  children,
  footer,
  onClose,
  maxWidth = 'max-w-3xl',
  dismissOnBackdrop = true,
  labelledBy,
  role = 'dialog',
  cardRef,
  bodyClassName,
  closeDisabled = false,
  closing = false,
}: {
  title: string;
  description?: string;
  /** Значок в шапке — тот же, что на кнопке ленты. */
  icon?: ReactNode;
  /** Тон значка в шапке: по умолчанию акцентный. */
  iconTone?: 'accent' | 'warning' | 'danger' | 'success';
  children: ReactNode;
  footer?: ReactNode;
  onClose: () => void;
  /** Ширина карточки: `max-w-*`. */
  maxWidth?: string;
  /** Щелчок мимо по подложке закрывает окно. */
  dismissOnBackdrop?: boolean;
  /** Идентификатор заголовка — для `aria-labelledby`. */
  labelledBy?: string;
  /** Роль окна: `alertdialog` — если от человека ждут ответа. */
  role?: 'dialog' | 'alertdialog';
  /** Ссылка на карточку окна — чтобы ловить фокус изнутри. */
  cardRef?: React.Ref<HTMLDivElement>;
  /**
   * Разметка тела — когда окно не «текст со полями», а две колонки.
   *
   * По умолчанию тело само прокручивается и имеет поля. Окну с двумя
   * колонками это не подходит: каждая колонка прокручивается сама, а поля
   * у них свои. Тогда разметку задаёт вызывающий.
   */
  bodyClassName?: string;
  /** Крестик не работает: окно закрывать нельзя (идёт операция). */
  closeDisabled?: boolean;
  /**
   * Окно гаснет: скоро его уберут из разметки.
   *
   * Само гашение делает вызывающий — он знает, когда окно снимут. Здесь
   * только вид: карточка и подложка уходят по шкале, а не за один кадр.
   */
  closing?: boolean;
}) {
  useEscape(onClose);

  // Ссылка на карточку может быть своей — тогда она получает тот же узел.
  const inner = useRef<HTMLDivElement>(null);
  const dialogRef = useRef<HTMLDialogElement>(null);
  const setCard = useCallback(
    (node: HTMLDivElement | null) => {
      inner.current = node;
      if (typeof cardRef === 'function') cardRef(node);
      else if (cardRef) (cardRef as RefObject<HTMLDivElement | null>).current = node;
    },
    [cardRef],
  );

  /**
   * Нативный `<dialog>` закрывает окно сам: верхний слой поверх всей
   * страницы, недоступность остального окна, ловушка фокуса, Escape и
   * возврат фокуса на кнопку, которая окно открыла.
   *
   * Поэтому own-хук ловушки фокуса больше не нужен — и не нужен свой
   * `aria-modal`: у нативного окна он есть по умолчанию.
   */
  useLayoutEffect(() => {
    const el = dialogRef.current;
    if (!el) return undefined;
    // StrictMode в разработке монтирует дерево дважды: второй раз окно
    // уже открыто, и повторный `showModal` бросил бы ошибку.
    if (!el.open) el.showModal();
    // Браузер кладёт фокус на первый фокусируемый потомок — а это карточка
    // (`tabindex="-1"`), то есть полноэкранная обёртка. Прежде фокус
    // ложился на первую кнопку окна, и это удобнее: с неё начинается
    // обход с клавиатуры. Если фокус уже стоит на `autofocus`-элементе —
    // не трогаем его.
    const active = document.activeElement;
    if (inner.current && (active === el || active === inner.current)) {
      const first = focusableIn(inner.current)[0];
      (first ?? inner.current).focus();
    }
    return () => {
      // Закрытие при снятии с разметки возвращает фокус на кнопку, которая
      // окно открыла: браузер делает это сам, если окно закрыть, а не просто
      // выбросить из DOM.
      if (el.open) el.close();
    };
  }, []);

  const iconStyle = {
    accent: 'bg-accent-soft text-accent-soft-fg',
    warning: 'bg-warning-soft text-warning-fg',
    danger: 'bg-danger-soft text-danger-fg',
    success: 'bg-success-soft text-success-fg',
  }[iconTone];

  return (
    <dialog
      ref={dialogRef}
      className={clsx(
        'mp-dialog fixed inset-0 m-0 h-full w-full max-h-none max-w-none items-center justify-center border-0 bg-transparent p-6 text-inherit',
        closing && 'mp-dialog-closing',
      )}
      role={role === 'alertdialog' ? 'alertdialog' : undefined}
      aria-label={labelledBy ? undefined : title}
      aria-labelledby={labelledBy}
      onCancel={(event) => {
        // Escape закрывает окно через `useEscape` выше — с анимацией ухода.
        // Браузеру закрывать его самому нельзя: окно должно исчезнуть
        // вместе с карточкой, а не мимо неё.
        event.preventDefault();
      }}
      onPointerDown={(event) => {
        if (dismissOnBackdrop && event.target === event.currentTarget) onClose();
      }}
    >
      <div
        ref={setCard}
        tabIndex={-1}
        className={clsx(
          'flex max-h-[86vh] w-full flex-col overflow-hidden rounded-2xl border border-line-mid bg-panel shadow-2xl',
          closing ? 'mp-anim-dialog-out' : 'mp-anim-dialog',
          maxWidth,
        )}
      >
        <header className="flex shrink-0 items-center gap-2.5 border-b border-line px-5 py-3">
          {icon && (
            <span
              className={clsx(
                'flex h-7 w-7 shrink-0 items-center justify-center rounded-lg',
                iconStyle,
              )}
            >
              {icon}
            </span>
          )}
          <div className="min-w-0 flex-1">
            <h2
              id={labelledBy}
              className="truncate text-sm font-semibold text-primary"
            >
              {title}
            </h2>
            {description && (
              // В две строки, а не в одну с многоточием: описание объясняет, что
              // делает окно, и обрезанное объяснение не объясняет ничего.
              <p className="mt-0.5 line-clamp-2 text-[11px] leading-snug text-muted">
                {description}
              </p>
            )}
          </div>
          <IconButton
            icon={<X className="h-4 w-4" />}
            label={t('ui.close')}
            disabled={closeDisabled}
            onClick={onClose}
          />
        </header>

        <div
          className={clsx(
            'min-h-0 flex-1',
            bodyClassName ?? 'overflow-y-auto overscroll-contain px-5 py-4',
          )}
        >
          {children}
        </div>

        {footer && (
          <footer className="flex shrink-0 flex-wrap items-center justify-end gap-2 border-t border-line px-5 py-3">
            {footer}
          </footer>
        )}
      </div>
    </dialog>
  );
}

/**
 * Раздел панели, при желании сворачиваемый.
 *
 * Сворачивание нужно там, где разделов много, а панель узкая: в сканере,
 * например, между лентой листов и настройками документа помещался редактор
 * кадра высотой в треть экрана, и до кнопок приходилось прокручивать всё
 * подряд. Свёрнутый раздел — это одна строка, и на экран умещается сразу всё.
 *
 * Состояние держится здесь, а не снаружи: раскрытие раздела ничего не меняет
 * в документе и запоминать его между сеансами незачем.
 */
export function Section({
  title,
  children,
  className,
  collapsible,
  defaultOpen = true,
  badge,
}: {
  title?: string;
  children: ReactNode;
  className?: string;
  /** Заголовок становится кнопкой. Без заголовка сворачивать нечего. */
  collapsible?: boolean;
  defaultOpen?: boolean;
  /** Короткая подпись у заголовка: видна и когда раздел свёрнут. */
  badge?: ReactNode;
}) {
  const [open, setOpen] = useState(defaultOpen);
  const folded = collapsible && title && !open;

  return (
    <section className={clsx('space-y-3', className)}>
      {title &&
        (collapsible ? (
          <button
            type="button"
            onClick={() => setOpen((value) => !value)}
            aria-expanded={open}
            className="flex w-full items-center gap-1.5 text-left text-[11px] font-semibold uppercase tracking-wider text-muted transition-colors hover:text-secondary"
          >
            <ChevronRight
              className={clsx('h-3 w-3 shrink-0 transition-transform', open && 'rotate-90')}
            />
            <span className="truncate">{title}</span>
            {badge && (
              <span className="ml-auto shrink-0 normal-case tracking-normal text-faint">
                {badge}
              </span>
            )}
          </button>
        ) : (
          <h3 className="text-[11px] font-semibold uppercase tracking-wider text-muted">
            {title}
          </h3>
        ))}
      {!folded && children}
    </section>
  );
}

export function Callout({
  kind = 'info',
  title,
  children,
}: {
  kind?: 'info' | 'warning' | 'danger' | 'success';
  title?: string;
  children: ReactNode;
}) {
  const styles = {
    info: 'border-accent-line bg-accent-soft text-accent-soft-fg',
    warning: 'border-warning-line bg-warning-soft text-warning-fg',
    danger: 'border-danger-line bg-danger-soft text-danger-fg',
    success: 'border-success-line bg-success-soft text-success-fg',
  }[kind];

  return (
    <div className={clsx('rounded-lg border px-3.5 py-3 text-xs leading-relaxed', styles)}>
      {title && <p className="mb-1 font-semibold">{title}</p>}
      {children}
    </div>
  );
}

/**
 * Полоса хода работы.
 *
 * `right` — то, что стоит справа от подписи. По умолчанию там процент;
 * загрузке модели важнее сказать «40 из 118 МБ»: процент без объёма не
 * говорит, сколько ещё ждать.
 */
export function ProgressBar({
  value,
  label,
  right,
}: {
  value: number;
  label?: string;
  right?: ReactNode;
}) {
  const percent = Math.round(Math.min(Math.max(value, 0), 1) * 100);
  return (
    <div
      // Полоса объявляется полосой: иначе экранная читалка видит просто
      // серую линию и не знает, сколько ждать.
      role="progressbar"
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={percent}
      aria-valuetext={typeof right === 'string' ? right : undefined}
      aria-label={label}
      className="space-y-1"
    >
      {(label || right) && (
        <div className="flex items-center justify-between gap-2 text-[11px] text-secondary">
          <span className="truncate">{label}</span>
          <span className="shrink-0 tabular-nums">{right ?? `${percent}%`}</span>
        </div>
      )}
      <div className="h-1.5 overflow-hidden rounded-full bg-panel">
        {/* Полоса едет по `transform`, а не по `width`: ширина — свойство
            раскладки, и каждый её кадр пересчитывает страницу. Масштаб
            живёт на композиторе и раскладку не трогает. */}
        <div
          className="h-full w-full origin-left bg-accent transition-transform duration-[var(--duration-base)]"
          style={{ transform: `scaleX(${percent / 100})` }}
        />
      </div>
    </div>
  );
}

export function Badge({
  children,
  tone = 'neutral',
}: {
  children: ReactNode;
  tone?: 'neutral' | 'blue' | 'green' | 'amber' | 'red';
}) {
  const tones = {
    neutral: 'bg-panel text-secondary',
    blue: 'bg-accent-soft text-accent-soft-fg',
    green: 'bg-success-soft text-success-fg',
    amber: 'bg-warning-soft text-warning-fg',
    red: 'bg-danger-soft text-danger-fg',
  }[tone];
  return (
    <span className={clsx('rounded-md px-2 py-0.5 text-[11px] font-medium', tones)}>
      {children}
    </span>
  );
}

export function EmptyState({
  icon,
  title,
  description,
  action,
}: {
  icon?: ReactNode;
  title: string;
  description?: string;
  action?: ReactNode;
}) {
  return (
    // `min-w-0` обязателен: без него колонка листа не может стать уже
    // содержимого, и на узком окне строка вылезала за правый край.
    <div className="flex min-w-0 flex-col items-center justify-center gap-3 px-6 py-12 text-center">
      {icon && (
        <div className="flex h-14 w-14 items-center justify-center rounded-2xl border border-line bg-base text-muted">
          {icon}
        </div>
      )}
      <div className="space-y-1">
        <h3 className="text-sm font-semibold text-primary">{title}</h3>
        {description && (
          <p className="max-w-sm text-xs leading-relaxed text-muted">{description}</p>
        )}
      </div>
      {action}
    </div>
  );
}

/** Строка «ключ — значение» для сводок и отчётов. */
export function DataRow({ label, value }: { label: string; value: ReactNode }) {
  return (
    <div className="flex items-baseline justify-between gap-4 border-b border-line py-1.5 last:border-0">
      <span className="shrink-0 text-xs text-muted">{label}</span>
      {/* Значение не обрезаем: обрезанное нельзя ни прочесть, ни скопировать,
          а в сводках это и есть главное. */}
      <span
        className="min-w-0 break-words text-right text-xs text-primary"
        title={typeof value === 'string' ? value : undefined}
      >
        {value}
      </span>
    </div>
  );
}

/** Поле выбора страниц с подсказкой по синтаксису. */
export function PageRangeInput({
  value,
  onChange,
  totalPages,
}: {
  value: string;
  onChange: (value: string) => void;
  totalPages?: number;
}) {
  return (
    <Field
      label={t('ui.pages.label')}
      hint={
        t('ui.pages.hint') +
        (totalPages ? `  ·  ${t('ui.pages.total', { total: totalPages })}` : '')
      }
    >
      <TextInput
        value={value}
        onChange={onChange}
        placeholder={t('ui.pages.placeholder')}
        monospace
      />
    </Field>
  );
}

/**
 * К каким страницам применить операцию.
 *
 * Раньше везде стояло одно поле «Страницы» с записью вроде `1-3,7`. Оно
 * остаётся — им пользуются, когда нужен именно диапазон, — но в большинстве
 * случаев человек хочет одно из трёх: эту страницу, все или те, что он уже
 * натыкал в панели эскизов. Заставлять его переводить своё намерение в
 * числа — лишняя работа, которую программа может сделать сама.
 */
export type PageScope = 'current' | 'all' | 'selected' | 'custom';

/**
 * Строка диапазона для ядра. Пустая означает «весь документ» — так его и
 * понимает `util::parse_page_ranges`.
 */
export function scopeToSpec(
  scope: PageScope,
  options: { currentPage: number; selection: number[]; custom: string },
): string {
  switch (scope) {
    case 'current':
      return String(options.currentPage);
    case 'selected':
      return pagesSpec(options.selection);
    case 'custom':
      return options.custom.trim();
    default:
      return '';
  }
}

export function PageScopePicker({
  scope,
  onScopeChange,
  custom,
  onCustomChange,
  currentPage,
  selection,
  totalPages,
}: {
  scope: PageScope;
  onScopeChange: (scope: PageScope) => void;
  custom: string;
  onCustomChange: (value: string) => void;
  currentPage: number;
  selection: number[];
  totalPages: number;
}) {
  const spec = scopeToSpec(scope, { currentPage, selection, custom });
  return (
    <Field
      label={t('ui.scope.label')}
      hint={
        scope === 'selected' && selection.length === 0
          ? t('ui.scope.nothingSelected')
          : t('ui.scope.willProcess', {
              spec: spec || t('ui.scope.wholeDocument', { total: totalPages }),
            })
      }
    >
      <div className="space-y-2">
        <Segmented
          value={scope}
          onChange={onScopeChange}
          options={[
            { value: 'current', label: t('ui.scope.current', { page: currentPage }) },
            { value: 'all', label: t('ui.scope.all', { total: totalPages }) },
            {
              value: 'selected',
              label: t('ui.scope.selected', { count: selection.length }),
              hint: t('ui.scope.selectedHint'),
            },
            { value: 'custom', label: t('ui.scope.custom') },
          ]}
        />
        {scope === 'custom' && (
          <TextInput
            value={custom}
            onChange={onCustomChange}
            placeholder={t('ui.scope.placeholder')}
            monospace
          />
        )}
      </div>
    </Field>
  );
}

/**
 * Компактная запись набора страниц: `1-3,7,10-12`.
 *
 * Ядро принимает и простое перечисление через запятую, но диапазоны короче, а
 * эту же строку пользователь видит в поле ввода и в уведомлении о результате.
 */
export function pagesSpec(pages: number[]): string {
  const sorted = [...new Set(pages)].sort((a, b) => a - b);
  if (sorted.length === 0) return '';

  const parts: string[] = [];
  let from = sorted[0];
  let previous = sorted[0];

  for (const page of sorted.slice(1)) {
    if (page === previous + 1) {
      previous = page;
      continue;
    }
    parts.push(from === previous ? `${from}` : `${from}-${previous}`);
    from = page;
    previous = page;
  }
  parts.push(from === previous ? `${from}` : `${from}-${previous}`);
  return parts.join(',');
}
