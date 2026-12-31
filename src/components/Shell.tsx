/**
 * Всплывающие уведомления.
 *
 * Лента переехала в `Ribbon.tsx`, строка состояния — в `StatusBar.tsx`,
 * вкладки документов — в `TitleBar.tsx`: каркас окна разросся до
 * полутысячи строк, и держать в одном файле четыре несвязанные области
 * экрана перестало быть удобным.
 */

import clsx from 'clsx';
import { AlertTriangle, Check, CircleX, FolderSearch, Info, X } from 'lucide-react';
import { useCallback, useEffect, useState } from 'react';

import { revealFile } from '../app/desktop';
import { useStore, type Notice } from '../app/store';
import { useLang } from '../lang/react';
import { Spinner, IconButton, useExit } from './ui';

// ---------------------------------------------------------------------------
// Уведомления
// ---------------------------------------------------------------------------

/**
 * Сколько живёт уведомление, прежде чем погаснуть само.
 *
 * Прогресс не гаснет по таймеру намеренно: он отражает живую задачу, и снимает
 * его тот, кто её запустил. Ошибке дано больше времени, чем успеху, — её нужно
 * успеть прочитать, она единственная объясняет, почему операция не вышла.
 */
const NOTICE_LIFETIME: Record<Notice['kind'], number | null> = {
  success: 4000,
  info: 4000,
  // Предупреждение живёт дольше обычного: в нём — что при разборе потерялось,
  // и это человек обязан прочитать, а не «информация мимоходом».
  warning: 12000,
  error: 10000,
  progress: null,
};

export function Notices() {
  const { notices, dismiss } = useStore();

  // Область живых сообщений на месте всегда, даже когда уведомлений нет:
  // программа чтения с экрана следит за областью и объявляет то, что в ней
  // появилось. Если бы она появлялась вместе с первым уведомлением, его
  // появление осталось бы необъявленным.
  //
  // Отступ справа — на ширину открытой шторки инструмента: правый нижний угол
  // окна занимает её подвал с кнопкой главного действия, и уведомление в этом
  // углу накрыло бы кнопку и перехватило щелчок. Ширину сообщает сама шторка —
  // `--mp-panel-width` на корне, см. `Panel` в `ui.tsx`; без шторки переменной
  // нет, и стопка возвращается к краю. `1rem` — тот же отступ, что был у
  // класса `right-4`.
  //
  // Ширина стопки — 24rem, но не больше места, что осталось слева от шторки:
  // окно сужается до 1024 px, а шторка растягивается до 640, и стопка в 384 px
  // уезжала за левый край на 32 px. Проценты здесь — от видимой части окна
  // (стопка `fixed`), а не `vw`: в `vw` входит полоса прокрутки.
  //
  // Два предела страхуют от вырожденного случая — шторки, которая шире окна
  // (масштаб 150 % в окне минимальной ширины): уже 8rem стопка не сжимается, а
  // отступ справа не даёт ей уехать за левый край. Тогда она ложится поверх
  // левого края шторки: уведомление целиком в окне лучше, чем спрятанное за
  // окном. Карточка при такой ширине перестраивается, см. `NoticeCard`.
  return (
    <div
      role="status"
      aria-live="polite"
      className="pointer-events-none fixed bottom-10 z-50 flex w-96 flex-col gap-2 @container"
      style={{
        right: 'min(calc(var(--mp-panel-width, 0px) + 1rem), calc(100% - 9rem))',
        maxWidth: 'max(8rem, calc(100% - var(--mp-panel-width, 0px) - 2rem))',
      }}
    >
      {notices.map((notice) => (
        <NoticeCard key={notice.id} notice={notice} onDismiss={dismiss} />
      ))}
    </div>
  );
}

/**
 * Одно уведомление со своим таймером.
 *
 * Таймер живёт здесь, а не в общем эффекте над всем списком, и это
 * принципиально. Раньше эффект зависел от массива `notices` целиком: любое
 * новое сообщение снимало и заводило заново таймеры **всех** остальных. Пока
 * операции идут одна за другой — а они так и идут, — ни одно уведомление не
 * доживало до конца отсчёта, и угол экрана зарастал. Отдельный компонент
 * отсчитывает только себя, и чужие сообщения ему безразличны.
 *
 * Наведение мышью отсчёт останавливает: пользователь читает — значит, сообщение
 * ещё нужно. После увода курсора отсчёт начинается заново, а не продолжается с
 * места остановки: так проще и так ведут себя все привычные всплывашки.
 */
function NoticeCard({
  notice,
  onDismiss,
}: {
  notice: Notice;
  onDismiss: (id: string) => void;
}) {
  const { notify } = useStore();
  const { t } = useLang();
  const [paused, setPaused] = useState(false);
  // Ошибка с действием («Показать в папке») по таймеру не гаснет: человек
  // мог не успеть ни прочитать, ни нажать. Закрывает её он сам.
  const lifetime =
    notice.kind === 'error' && notice.outputs?.length ? null : NOTICE_LIFETIME[notice.kind];
  // Уведомление гаснет перед уходом: карточка, исчезнувшая за один кадр,
  // читается как обрыв.
  const { closing, requestExit } = useExit(180);
  // Зависимость от всего уведомления, а не только от его номера: сообщение
  // с тем же номером заменяет прежнее (одинаковые тосты не копятся), и отсчёт
  // нового должен начаться заново.
  const dismiss = useCallback(
    () => requestExit(() => onDismiss(notice.id)),
    [requestExit, onDismiss, notice],
  );

  useEffect(() => {
    if (lifetime === null || paused) return;
    const timer = window.setTimeout(dismiss, lifetime);
    return () => window.clearTimeout(timer);
  }, [lifetime, paused, dismiss]);

  // Рамка и значок несут один смысл: получилось — зелёный, не получилось —
  // красный, с оговоркой — жёлтый, заметка без результата — нейтральный.
  //
  // Акцент для этого не годится: на машине с красным акцентом Windows обычная
  // заметка выглядит как ошибка, и человек не понимает, что произошло.
  const tone = {
    success: 'border-success-line bg-success-soft',
    error: 'border-danger-line bg-danger-soft',
    warning: 'border-warning-line bg-warning-soft',
    info: 'border-line-mid bg-base/95',
    progress: 'border-line-mid bg-base/95',
  }[notice.kind];

  const iconTone = {
    success: 'text-success-fg',
    error: 'text-danger-fg',
    warning: 'text-warning-fg',
    info: 'text-muted',
    progress: 'text-muted',
  }[notice.kind];

  // Форма значка различает тон, а цвет — смысл: ошибка это крест в круге,
  // предупреждение — треугольник. Когда-то у обоих был треугольник, и
  // жёлтое с красным различались только цветом — на выцветшем экране
  // или при печати это было неразличимо.
  const Icon = {
    success: Check,
    error: CircleX,
    info: Info,
    warning: AlertTriangle,
    progress: Spinner,
  }[notice.kind];

  // Раньше здесь стоял `.catch(() => undefined)`, и кнопка на переименованном
  // или удалённом файле просто ничего не делала — молча, без следа. Теперь
  // показ файла — общий `revealFile`, и молчать не выйдет.
  const reveal = (path: string) => revealFile(path, notify);

  return (
    <div
      onMouseEnter={() => setPaused(true)}
      onMouseLeave={() => setPaused(false)}
      className={clsx(
        'pointer-events-auto relative rounded-xl border px-4 py-3 shadow-2xl backdrop-blur',
        closing ? 'mp-anim-toast-out' : 'mp-anim-toast',
        tone,
      )}
    >
      {/* В узкой стопке (уже 14rem) текст уходит на вторую строку, а кнопка
          закрытия всплывает в правый верхний угол: в одну строку рядом со
          значком и кнопкой тексту остаётся три-четыре символа, и уведомление
          вытягивается в ленту. Позиционируется обёртка кнопки, а не сама
          кнопка: `IconButton` оборачивает кнопку в `span` с подсказкой, и
          `absolute` на кнопке считался от этой обёртки — кнопка уезжала в
          левый нижний угол окна. */}
      <div className="flex items-start gap-2.5 @max-[14rem]:flex-wrap">
        <span className={clsx('mt-0.5 shrink-0', iconTone)}>
          {notice.kind === 'progress' ? (
            <Spinner className="h-3.5 w-3.5" />
          ) : (
            <Icon className="h-4 w-4" />
          )}
        </span>
        <div className="min-w-0 flex-1 break-words @max-[14rem]:basis-full">
          <p className="text-xs font-semibold text-primary">{notice.title}</p>
          {notice.detail && (
            <p className="mt-1 text-[11px] leading-relaxed text-secondary">{notice.detail}</p>
          )}
          {notice.progress !== undefined && (
            <div className="mt-2 h-1 overflow-hidden rounded-full bg-panel">
              <div
                className="h-full w-full origin-left bg-accent transition-transform duration-[var(--duration-base)]"
                style={{ transform: `scaleX(${Math.round(notice.progress * 100) / 100})` }}
              />
            </div>
          )}
          {notice.outputs && notice.outputs.length > 0 && (
            <button
              type="button"
              onClick={() => reveal(notice.outputs![0])}
              className="mt-2 inline-flex items-center gap-1.5 text-[11px] font-medium text-accent-soft-fg transition-colors hover:underline @max-[14rem]:items-start @max-[14rem]:text-left"
            >
              {/* В узкой карточке подпись переносится на две строки: значок
                  остаётся у первой строки, а текст выравнивается по левому
                  краю — по центру вторая строка смотрелась оторванно. */}
              <FolderSearch className="h-3.5 w-3.5 @max-[14rem]:mt-px @max-[14rem]:shrink-0" />
              {t('shell.notice.showInFolder')}
            </button>
          )}
        </div>
        <IconButton
          icon={<X className="h-3.5 w-3.5" />}
          label={t('shell.notice.dismiss')}
          size="sm"
          onClick={dismiss}
          className="-mr-1 -mt-1 shrink-0 @max-[14rem]:m-0"
          wrapperClassName="@max-[14rem]:absolute @max-[14rem]:right-3 @max-[14rem]:top-2"
        />
      </div>
    </div>
  );
}
