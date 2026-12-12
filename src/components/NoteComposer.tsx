/**
 * Ввод текста **прямо на листе**, а не во всплывающем окне.
 *
 * Раньше по щелчку открывалась панелька сбоку: человек печатал в одном месте, а
 * текст появлялся в другом — и подобрать кегль или цвет, не видя результата на
 * странице, было нельзя. Теперь рамка, которую протянули мышью, и есть поле
 * ввода: те же координаты, тот же масштаб, тот же шрифт и цвет. Что набрано, то
 * и ляжет в документ.
 *
 * Поле — обычная `textarea` с прозрачным фоном. `contentEditable` дал бы
 * разметку внутри (жирные слова, ссылки), а ядро пишет в PDF простой текст с
 * едиными свойствами на весь блок: расхождение между тем, что видно, и тем, что
 * сохранится, вылезло бы на первом же вставленном из браузера абзаце.
 *
 * Закрывается по щелчку вне рамки, по Escape и по Enter (Shift+Enter — новая
 * строка). Пустой текст ничего не создаёт: протянул рамку, передумал — и следа
 * не осталось.
 *
 * Одно поле на всех: заметки разметки, блоки и аннотации редактора, правка
 * готового текста. Два поля однажды разошлись бы в мелочах — в одном рамка
 * росла бы под текст, в другом нет, — и как раз там, где это больнее всего.
 */

import { useEffect, useRef, useState, type ReactNode, type RefObject } from 'react';

import { formatCommand, nextSize, type FormatCommand } from '../app/hotkeys';
import { undoInField, useTextHistory } from '../app/textundo';
import {
  isTransparent,
  noteFontCss,
  noteFontName,
  useView,
  type MarkupStyle,
  type TextAlign,
} from '../app/view';
import { useLang } from '../lang/react';
import { NoteToolbar } from './NoteToolbar';
import { isComposingEvent, openDropdown } from './ui';

/** Лист в ленте просмотрщика: где он стоит, в пикселях. */
export interface SheetBox {
  number: number;
  left: number;
  top: number;
}

/** Как выглядит текст в поле — ровно так, как он ляжет в файл. */
export interface ComposerLook {
  color: string;
  /** Подложка; прозрачная — `transparent`. */
  background: string;
  /** Гарнитура для CSS. */
  fontFamily: string;
  bold: boolean;
  italic: boolean;
  align: TextAlign;
  /** Кегль в пунктах. */
  size: number;
  lineHeight: number;
  /** Поля внутри рамки — доли кегля. */
  padding: number;
}

/** Вид заметки из настроек панели форматирования. */
export function noteLook(style: MarkupStyle): ComposerLook {
  return {
    color: style.noteText,
    background: isTransparent(style.noteBackground) ? 'transparent' : style.noteBackground,
    fontFamily: noteFontCss(noteFontName(style)),
    bold: style.noteBold,
    italic: style.noteItalic,
    align: style.noteAlign,
    size: style.noteSize,
    lineHeight: style.noteLineHeight,
    padding: 0.35,
  };
}

export function NoteComposer({
  draft,
  box,
  scale,
  onCommit,
  onCancel,
  initialText = '',
  look,
  toolbar = true,
  onFormat,
  fontRef,
  singleLine = false,
  typewriter = false,
  placeholder,
}: {
  draft: { page: number; rect: { left: number; top: number; width: number; height: number } };
  box: SheetBox;
  scale: number;
  onCommit: (text: string, height: number) => void;
  onCancel: () => void;
  /** С чего начать: у правки готового текста — с того, что написано. */
  initialText?: string;
  /** Вид текста; по умолчанию — из панели форматирования. */
  look?: ComposerLook;
  /**
   * Панель форматирования над рамкой: `true` — панель заметок (настройки в
   * состоянии просмотра), своя — у правки строки, `false` — без панели.
   */
  toolbar?: boolean | ReactNode;
  /**
   * Сочетания Word в поле: Ctrl+B, Ctrl+I, Ctrl+E, Ctrl+] и прочие. По
   * умолчанию правят настройки заметок — те же, что панель над рамкой.
   */
  onFormat?: (command: FormatCommand) => void;
  /** Список гарнитур своей панели — его открывает Ctrl+D. */
  fontRef?: RefObject<HTMLButtonElement | null>;
  /** Одна строка: Enter — «готово», рамка растёт вширь, а не вниз. */
  singleLine?: boolean;
  /**
   * «Пишущая машинка»: строки не переносятся, Enter — новая строка, поле
   * растёт и вширь, и вниз — под набранное.
   */
  typewriter?: boolean;
  placeholder?: string;
}) {
  const { t } = useLang();
  const view = useView();
  const appearance = look ?? noteLook(view.markupStyle);
  const ownFontRef = useRef<HTMLButtonElement>(null);
  const fontList = fontRef ?? ownFontRef;

  // Оформление по сочетанию — то же, что кнопки панели заметок.
  const format = (command: FormatCommand) => {
    if (onFormat) {
      onFormat(command);
      return;
    }
    const style = view.markupStyle;
    switch (command.kind) {
      case 'bold':
        view.setMarkupStyle({ noteBold: !style.noteBold });
        break;
      case 'italic':
        view.setMarkupStyle({ noteItalic: !style.noteItalic });
        break;
      case 'align':
        view.setMarkupStyle({ noteAlign: command.align });
        break;
      case 'size':
        view.setMarkupStyle({ noteSize: nextSize(style.noteSize, command.step, command.by) });
        break;
      case 'font':
        break;
    }
  };
  const [text, setText] = useState(initialText);
  // История набора: своя отмена браузера в контролируемом поле не работает.
  const history = useTextHistory();
  // Высота рамки — та, что задал человек, протянув её мышью. Под текст она
  // не растёт (кроме «машинки»): не влезшее ядро уводит на новые листы, а
  // не обрезает молча.
  const [height, setHeight] = useState(draft.rect.height);
  // Однострочное поле растёт вширь: новый текст бывает длиннее старого, и
  // прокрутка внутри рамки спрятала бы его начало.
  const [width, setWidth] = useState(draft.rect.width);
  const field = useRef<HTMLTextAreaElement>(null);
  const shell = useRef<HTMLDivElement>(null);
  // Текст и высоту читаем из ссылки: обработчик щелчка вне рамки ставится один
  // раз, и без неё он бы навсегда запомнил пустую строку.
  const latest = useRef({ text: initialText, height: draft.rect.height });
  latest.current = { text, height };

  // Обработчики на документе ставятся один раз, а запись читает оформление из
  // замыкания вызывающего — значит, звать надо самое свежее.
  const commitRef = useRef(onCommit);
  commitRef.current = onCommit;

  // Фокус возвращается после того, как список закрылся и событие отработало.
  const refocus = () => window.setTimeout(() => field.current?.focus(), 0);

  // Панель заметок в ленте правит то же оформление, что панель над рамкой
  // (`markupStyle`), и для рамки она своя — как будто стоит над ней. Своя
  // панель у правки строки правит строку, а лента — заметки, и её щелчок
  // остаётся щелчком мимо.
  //
  // Раскрытый список шрифтов или кегля стоит в портале (`Dropdown`), то есть
  // снаружи рамки, — но раскрыть его можно только из панели, и пункт в нём не
  // «мимо»: иначе выбор шрифта закрывал бы рамку.
  const sharesRibbon = toolbar === true;
  const ourPanel = (target: EventTarget | null): HTMLElement | null => {
    const element = target as HTMLElement | null;
    if (!element || typeof element.closest !== 'function') return null;
    if (shell.current?.contains(element)) return element;
    if (element.closest('[data-floating-list]')) return element;
    return sharesRibbon && element.closest('[data-text-style]') ? element : null;
  };
  const ourPanelRef = useRef(ourPanel);
  ourPanelRef.current = ourPanel;

  useEffect(() => {
    const element = field.current;
    if (!element) return;
    element.focus();
    // Правку готового текста начинают с выделенного целиком: чаще всего его
    // заменяют, а не дописывают.
    if (initialText) element.select();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // Рамка поля: её ширина не входит в `scrollWidth`, а `scrollWidth` — это
  // ширина содержимого. Без рамки поле вырастает на пару пикселей меньше
  // текста, и горизонтальная полоса прокрутки появляется навсегда — а в поле
  // высотой в одну строку она накрывает собой сам текст.
  const [chrome, setChrome] = useState(0);

  useEffect(() => {
    const element = field.current;
    if (!element) return;
    const style = getComputedStyle(element);
    setChrome(parseFloat(style.borderLeftWidth) + parseFloat(style.borderRightWidth));
  }, []);

  useEffect(() => {
    const element = field.current;
    if (!element) return;
    // `scrollHeight` — высота содержимого вместе с полями, ровно то, что нужно
    // рамке. Переводим экранные точки обратно в пункты страницы.
    //
    // Рамка под текст **не растёт**: её размер задал человек, когда протянул
    // её мышью, и именно этот размер уходит в файл. Не влезший текст — на
    // новые листы (или обрезается, если так выбрано в подсказке над листом).
    //
    // Растёт только «машинка»: там строки идут по Enter, и рамка обязана
    // вместить их все — иначе последняя строка ушла бы за край молча.
    if (singleLine || typewriter) {
      // Рамка поля входит в его ширину, а `scrollWidth` её не считает: без
      // этого добавления текст всегда чуть шире поля, и полоса прокрутки
      // появляется даже там, где она не нужна.
      const needed = (element.scrollWidth + chrome) / scale;
      if (needed > width + 0.5) setWidth(needed);
    }
    if (typewriter) {
      // Рамка поля съедает высоту: без неё содержимое всегда чуть выше поля.
      const needed = (element.scrollHeight + chrome) / scale;
      if (needed > height + 0.5) setHeight(needed);
    }
  }, [text, scale, height, width, singleLine, typewriter, chrome]);

  // Щелчок вне рамки — это «готово», как в любом редакторе. Слушаем нажатие, а
  // не потерю фокуса: кнопки панели форматирования фокус тоже забирают, и по
  // `blur` окно закрывалось бы при попытке выбрать цвет.
  //
  // Панель шрифта в ленте — не «мимо»: раньше щелчок по её списку закрывал
  // рамку, а погашенное нажатие ещё и не давало списку раскрыться. Человек
  // жал второй раз и менял шрифт уже следующей рамки.
  useEffect(() => {
    const onDown = (event: PointerEvent) => {
      if (ourPanelRef.current(event.target)) return;
      event.preventDefault();
      event.stopPropagation();
      // Набранный, но не принятый кегль: поле принимает его по уходу, а
      // погашенное нажатие фокус не уводит. Без этого «24» в кегле и щелчок
      // по листу записывали заметку прежним кеглем, и набранное пропадало.
      const active = document.activeElement as HTMLElement | null;
      if (active && active !== field.current && active.tagName === 'INPUT' && ourPanelRef.current(active)) {
        active.blur();
        // Оформление обновится рендером, а запись читает его из замыкания:
        // ждём, пока новое замыкание дойдёт до `commitRef`.
        window.setTimeout(() => commitRef.current(latest.current.text, latest.current.height), 0);
        return;
      }
      commitRef.current(latest.current.text, latest.current.height);
    };
    // Фаза перехвата: обработчик срабатывает раньше просмотрщика, и тот же
    // щелчок не успевает начать новую рамку.
    window.addEventListener('pointerdown', onDown, true);
    return () => window.removeEventListener('pointerdown', onDown, true);
  }, []);

  // Курсор — обратно в текст после выбора в панели: над рамкой и в ленте.
  // Слушаем документ, а не обёртку панели: лента в другом месте дерева.
  //
  // Мышью курсор из текста и не уходит — панель гасит нажатие на кнопку
  // списка, а список — на свои пункты. Возвращать его нужно после клавиатуры:
  // Ctrl+D, выбор стрелками, Enter; список шлёт `change` и на прежнее
  // значение, поэтому «тот же шрифт ещё раз» тоже возвращает курсор.
  useEffect(() => {
    const onChange = (event: Event) => {
      const element = ourPanelRef.current(event.target);
      if (element?.tagName === 'SELECT' || element?.getAttribute('role') === 'combobox') refocus();
    };
    const onKey = (event: KeyboardEvent) => {
      const element = ourPanelRef.current(event.target);
      if (!element || element === field.current) return;
      if (event.key === 'Enter' && !isComposingEvent(event) && element.tagName === 'INPUT') refocus();
      // Escape в раскрытом списке закрывает список и дальше не идёт; здесь —
      // уже закрытый: обратно в текст.
      if (event.key === 'Escape') refocus();
    };
    document.addEventListener('change', onChange);
    document.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('change', onChange);
      document.removeEventListener('keydown', onKey);
    };
  }, []);

  const left = box.left + draft.rect.left * scale;
  const top = box.top + draft.rect.top * scale;
  // Поле правки строки должно быть не ниже самой строки текста: высота
  // строки в PDF — это ascent и descent шрифта, а строка в поле с межстрочным
  // интервалом чуть выше. Поле ниже — и текст в нём обрезался бы, а полоса
  // прокрутки, если бы она появилась, накрыла бы его собой.
  const textHeight = appearance.size * appearance.lineHeight * scale;
  const boxHeight = singleLine ? Math.max(height * scale, textHeight + chrome) : height * scale;

  // Панель прижимается к верхнему краю рамки, а если та у самого верха
  // страницы — уезжает под неё, чтобы не оказаться за пределами видимого.
  const toolbarAbove = top - box.top > 44;

  return (
    <div ref={shell} className="mp-anim-fade pointer-events-auto absolute z-40" style={{ left, top }}>
      {toolbar !== false && (
        <div
          className="absolute left-0 z-10"
          style={toolbarAbove ? { bottom: boxHeight + 8 } : { top: boxHeight + 8 }}
        >
          {toolbar === true ? <NoteToolbar floating fontRef={ownFontRef} /> : toolbar}
        </div>
      )}

      <textarea
        ref={field}
        aria-label={t('editor.note.composer.aria')}
        value={text}
        onChange={(event) => {
          const next = event.target.value;
          history.record(text, next);
          setText(next);
        }}
        onKeyDown={(event) => {
          event.stopPropagation();
          // Ctrl+Z в поле отменяет набор, а не правку документа.
          if (undoInField(event, history, text, setText)) return;
          const command = formatCommand(event);
          if (command) {
            event.preventDefault();
            if (command.kind === 'font') openDropdown(fontList.current);
            else format(command);
            return;
          }
          if (event.key === 'Escape') onCancel();
          // Enter — записать, Shift+Enter — новая строка: так привыкли все
          // мессенджеры и почта, а Ctrl+Enter из Word никто не помнит.
          // Набор иероглифов Enter не отправляет: он подтверждает слово.
          if (event.key === 'Enter' && !event.shiftKey && !isComposingEvent(event.nativeEvent)) {
            event.preventDefault();
            onCommit(text, height);
          }
        }}
        placeholder={placeholder ?? t('editor.note.composer.placeholder')}
        spellCheck={false}
        wrap={singleLine || typewriter ? 'off' : 'soft'}
        className={
          typewriter
            ? 'block resize-none overflow-hidden rounded-sm border border-dotted border-accent-line outline-none placeholder:text-secondary'
            : singleLine
              // Правка строки — в одну строку, и полосы прокрутки внутри поля
              // быть не должно: она занимает место в строке и накрывает собой
              // текст. Поле и так растёт под текст, так что прокручивать
              // нечего.
              ? 'block resize-none overflow-hidden rounded-sm border border-dashed border-accent-line outline-none placeholder:text-secondary'
              // Рамка не растёт под текст, поэтому лишнее прокручивается
              // внутри: иначе набранное просто не было бы видно.
              : 'block resize-none overflow-auto rounded-sm border border-dashed border-accent-line outline-none placeholder:text-secondary'
        }
        style={{
          width: width * scale,
          height: boxHeight,
          // Ровно те свойства, с которыми текст уйдёт в файл, — и в том же
          // масштабе, в каком показана страница.
          background: appearance.background,
          color: appearance.color,
          fontFamily: appearance.fontFamily,
          fontWeight: appearance.bold ? 700 : 400,
          fontStyle: appearance.italic ? 'italic' : 'normal',
          textAlign: appearance.align,
          fontSize: appearance.size * scale,
          lineHeight: appearance.lineHeight,
          padding: appearance.size * appearance.padding * scale,
          whiteSpace: singleLine || typewriter ? 'pre' : undefined,
        }}
      />
    </div>
  );
}
