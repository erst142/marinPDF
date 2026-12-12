/**
 * Горячие клавиши — те, к которым руки привыкли в Word.
 *
 * Обработчики живут там, где их состояние: «Сохранить» и «Отменить» — в
 * строке заголовка, листание — в просмотрщике, «Жирный» — в поле ввода на
 * листе. Здесь только список (он же окно-подсказка по F1) и общие правила:
 *
 * * **в поле ввода сочетание принадлежит полю.** Ctrl+Z там отменяет набор, а
 *   не правку документа; Ctrl+A выделяет набранное, а не страницу. Исключение
 *   — сочетания, которых у поля нет вовсе (Ctrl+S, F12): их отдавать некому.
 *   Отмену набора поле ведёт само (`app/textundo.ts`): браузерная в
 *   контролируемом поле не работает — React переписывает значение, и
 *   Chromium чистит стек;
 * * **раскладка не важна.** Буква берётся из `event.code` (`KeyB`), а не из
 *   `event.key`: в русской раскладке Ctrl+B приходит как «и», и сочетание
 *   молча не срабатывало бы у половины пользователей.
 */

import type { MessageKey } from '../lang/areas';

/** Сочетание для окна-подсказки. */
export interface Shortcut {
  /**
   * Само сочетание: имена клавиш языком не меняются.
   *
   * Поле — ещё и ключ элемента в списке подсказки, поэтому оно постоянно:
   * перевод здесь застыл бы на языке, который был при импорте модуля.
   */
  keys: string;
  /**
   * Что сочетание делает — ключ надписи.
   *
   * Текст лежит в словаре, а не здесь: список один на подсказку и на
   * документацию, и надпись в нём должна звучать по-русски и по-английски.
   */
  action: MessageKey;
  /**
   * Сочетание с русским словом — «Ctrl+колесо · щипок». Такое имя клавиши
   * переводится, а обычные «Ctrl+N» остаются как есть.
   */
  keysLabel?: MessageKey;
}

export interface ShortcutGroup {
  title: MessageKey;
  items: Shortcut[];
}

export const SHORTCUTS: ShortcutGroup[] = [
  {
    title: 'shell.hotkeys.group.file',
    items: [
      { keys: 'Ctrl+N', action: 'shell.hotkeys.action.newDocument' },
      { keys: 'Ctrl+O', action: 'shell.hotkeys.action.open' },
      { keys: 'Ctrl+S', action: 'shell.hotkeys.action.save' },
      { keys: 'F12 · Ctrl+Shift+S', action: 'shell.hotkeys.action.saveAs' },
      { keys: 'Ctrl+P', action: 'shell.hotkeys.action.print' },
      { keys: 'Ctrl+W · Ctrl+F4', action: 'shell.hotkeys.action.closeDocument' },
      { keys: 'Ctrl+Tab · Ctrl+F6', action: 'shell.hotkeys.action.nextDocument' },
      { keys: 'Ctrl+Shift+Tab', action: 'shell.hotkeys.action.previousDocument' },
    ],
  },
  {
    title: 'shell.hotkeys.group.edit',
    items: [
      { keys: 'Ctrl+Z', action: 'shell.hotkeys.action.undo' },
      { keys: 'Ctrl+Y · Ctrl+Shift+Z', action: 'shell.hotkeys.action.redo' },
      { keys: 'Ctrl+C', action: 'shell.hotkeys.action.copySelection' },
      { keys: 'Ctrl+A', action: 'shell.hotkeys.action.selectAllText' },
      { keys: 'Delete', action: 'shell.hotkeys.action.deleteSelection' },
      { keys: 'Esc', action: 'shell.hotkeys.action.leaveEdit' },
    ],
  },
  {
    title: 'shell.hotkeys.group.search',
    items: [
      { keys: 'Ctrl+F · Ctrl+H', action: 'shell.hotkeys.action.findInDocument' },
      { keys: 'Enter · Shift+Enter', action: 'shell.hotkeys.action.nextMatch' },
      { keys: 'Ctrl+G · F5', action: 'shell.hotkeys.action.goToPage' },
      { keys: 'PageUp · PageDown', action: 'shell.hotkeys.action.screenUpDown' },
      { keys: 'Ctrl+PageUp · Ctrl+PageDown', action: 'shell.hotkeys.action.pageUpDown' },
      { keys: 'Ctrl+Home · Ctrl+End', action: 'shell.hotkeys.action.firstLastPage' },
    ],
  },
  {
    title: 'shell.hotkeys.group.view',
    items: [
      { keys: 'Ctrl+ +  ·  Ctrl+ −', action: 'shell.hotkeys.action.zoomInOut' },
      { keys: 'Ctrl+0', action: 'shell.hotkeys.action.zoom100' },
      {
        // Название клавиши переводится, поэтому подпись живёт в словаре, а
        // само сочетание остаётся постоянным ключом элемента списка.
        keys: 'Ctrl+wheel',
        keysLabel: 'shell.hotkeys.keys.wheel',
        action: 'shell.hotkeys.action.zoomToPoint',
      },
      { keys: 'Ctrl+F1', action: 'shell.hotkeys.action.collapseRibbon' },
      { keys: 'F11', action: 'shell.hotkeys.action.readingMode' },
      { keys: 'Ctrl+Shift+Q', action: 'shell.hotkeys.action.qrMode' },
      { keys: 'Ctrl+K', action: 'shell.hotkeys.action.allTools' },
      { keys: 'Ctrl+Shift+O', action: 'shell.hotkeys.action.organizer' },
      { keys: 'F1', action: 'shell.hotkeys.action.thisHelp' },
    ],
  },
  {
    title: 'shell.hotkeys.group.text',
    items: [
      { keys: 'Ctrl+B', action: 'shell.hotkeys.action.bold' },
      { keys: 'Ctrl+I', action: 'shell.hotkeys.action.italic' },
      { keys: 'Ctrl+U', action: 'shell.hotkeys.action.underline' },
      { keys: 'Ctrl+L · Ctrl+E · Ctrl+R', action: 'shell.hotkeys.action.align' },
      { keys: 'Ctrl+J', action: 'shell.hotkeys.action.justify' },
      { keys: 'Ctrl+] · Ctrl+[', action: 'shell.hotkeys.action.sizePoint' },
      { keys: 'Ctrl+Shift+> · Ctrl+Shift+<', action: 'shell.hotkeys.action.sizeGrade' },
      { keys: 'Ctrl+D · Ctrl+Shift+F', action: 'shell.hotkeys.action.chooseFont' },
      { keys: 'Enter', action: 'shell.hotkeys.action.writeText' },
    ],
  },
  {
    title: 'shell.hotkeys.group.review',
    items: [
      { keys: 'Ctrl+Alt+M', action: 'shell.hotkeys.action.commentSelection' },
      { keys: 'Ctrl+Shift+E', action: 'shell.hotkeys.action.reviewPane' },
      { keys: 'Enter', action: 'shell.hotkeys.action.writeComment' },
    ],
  },
];

/** Набирает ли человек текст прямо сейчас. */
export function isTypingTarget(target: EventTarget | null): boolean {
  const element = target as HTMLElement | null;
  if (!element || typeof element.tagName !== 'string') return false;
  const tag = element.tagName;
  if (tag === 'TEXTAREA' || element.isContentEditable) return true;
  if (tag !== 'INPUT') return false;
  // Флажок и ползунок — не набор текста: Ctrl+S на них должен сохранять.
  const type = (element as HTMLInputElement).type;
  return !['checkbox', 'radio', 'range', 'button', 'submit', 'color'].includes(type);
}

/**
 * Клавиша принадлежит списку в фокусе: стрелки, Home и End, PageUp и
 * PageDown, буквы и Escape выбирают в нём и закрывают его.
 *
 * Полем ввода список не считается (`isTypingTarget`), и просмотрщик забирал
 * себе Home и End: в списке шрифтов, открытом по Ctrl+D, End не выбирал
 * последний шрифт, а уводил документ на последнюю страницу. Escape у
 * правленой строки выключал весь редактор. Сочетания с Ctrl остаются
 * приложению: Ctrl+S в списке шрифтов сохраняет, как в Word.
 */
export function isListKey(event: KeyboardEvent): boolean {
  const element = event.target as HTMLElement | null;
  // Свой список (`Dropdown`) — кнопка с ролью `combobox`: раскрытый, он клавиши
  // гасит сам, а закрытому Escape и стрелки нужны, чтобы раскрыться.
  const list = element?.tagName === 'SELECT' || element?.getAttribute?.('role') === 'combobox';
  return list && !event.ctrlKey && !event.metaKey;
}

/** Буква сочетания независимо от раскладки: `KeyB` → `b`. */
export function letterOf(event: KeyboardEvent | React.KeyboardEvent): string {
  const code = event.code ?? '';
  if (code.startsWith('Key')) return code.slice(3).toLowerCase();
  if (code.startsWith('Digit')) return code.slice(5);
  return event.key.toLowerCase();
}

/** Команда оформления текста — что поле ввода на листе делает по сочетанию. */
export type FormatCommand =
  | { kind: 'bold' }
  | { kind: 'italic' }
  | { kind: 'align'; align: 'left' | 'center' | 'right' }
  | { kind: 'size'; step: 1 | -1; by: 'point' | 'grade' }
  | { kind: 'font' };

/**
 * Сочетание Word → команда оформления. `null` — сочетание не про оформление,
 * и поле обрабатывает его само (Ctrl+C, Ctrl+Z внутри набора и прочее).
 */
export function formatCommand(event: KeyboardEvent | React.KeyboardEvent): FormatCommand | null {
  if (!(event.ctrlKey || event.metaKey) || event.altKey) return null;
  const code = event.code;
  if (event.shiftKey) {
    // Ctrl+Shift+> и < — клавиши точки и запятой, в любой раскладке.
    if (code === 'Period') return { kind: 'size', step: 1, by: 'grade' };
    if (code === 'Comma') return { kind: 'size', step: -1, by: 'grade' };
    if (code === 'KeyF') return { kind: 'font' };
    return null;
  }
  switch (code) {
    case 'KeyB':
      return { kind: 'bold' };
    case 'KeyI':
      return { kind: 'italic' };
    case 'KeyL':
      return { kind: 'align', align: 'left' };
    case 'KeyE':
      return { kind: 'align', align: 'center' };
    case 'KeyR':
      return { kind: 'align', align: 'right' };
    case 'BracketRight':
      return { kind: 'size', step: 1, by: 'point' };
    case 'BracketLeft':
      return { kind: 'size', step: -1, by: 'point' };
    case 'KeyD':
      return { kind: 'font' };
    default:
      return null;
  }
}

/** Ступени кегля, как в списке Word. */
export const FONT_SIZES = [8, 9, 10, 10.5, 11, 12, 14, 16, 18, 20, 22, 24, 26, 28, 36, 48, 72] as const;

/** Кегль после команды: на пункт или на ступень списка. */
export function nextSize(size: number, step: 1 | -1, by: 'point' | 'grade'): number {
  if (by === 'point') return Math.min(500, Math.max(1, Math.round(size) + step));
  if (step > 0) return FONT_SIZES.find((value) => value > size + 0.01) ?? Math.min(500, size + 12);
  const smaller = FONT_SIZES.findLast((value) => value < size - 0.01);
  return smaller ?? Math.max(1, size - 1);
}

/**
 * Сигналы между частями окна: сочетание ловит одна, а делать нечто должна
 * другая. Например, Ctrl+G приходит в окно, а поле номера страницы живёт в
 * строке состояния. Событие на `window` не требует общего родителя.
 */
export const SIGNALS = {
  focusPage: 'marin:focus-page',
  showHotkeys: 'marin:show-hotkeys',
  newComment: 'marin:new-comment',
} as const;

export function signal(name: (typeof SIGNALS)[keyof typeof SIGNALS]): void {
  window.dispatchEvent(new CustomEvent(name));
}
