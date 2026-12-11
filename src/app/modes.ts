/**
 * Активный режим: как его называют, каким значком помечают, что делает в нём
 * мышь и чем его можно настроить.
 *
 * Описание держится здесь, а не в ленте и не в просмотрщике: показывают его
 * чип в строке вкладок и меню под ним. Две копии одного текста разошлись бы
 * сразу же — и человек увидел бы «Текст» с подсказкой от «Правки текста».
 *
 * Раньше то же самое было в трёх местах: полоса над листом знала и название
 * режима, и его настройки, и пояснение, а чип в ленте — только название.
 * Теперь всё это в чипе: название, режимы работы функции (рядом с чипом) и
 * пояснение (подсказка при наведении).
 */

import {
  Circle,
  Crop,
  Eraser,
  FilePenLine,
  Hand,
  Highlighter,
  Images,
  Link2,
  MessageSquarePlus,
  MousePointer2,
  Pencil,
  QrCode,
  RectangleHorizontal,
  Square,
  StickyNote,
  type LucideIcon,
} from 'lucide-react';

import type { MessageKey } from '../lang/areas';
import type {
  EditorAction,
  EditorOnPage,
  EditorOptions,
  MarkupStyle,
  PointerTool,
} from './view';

/**
 * Активен ли режим научных статей.
 *
 * Режим — это общий переключатель: пока он выключен, ни одна его функция
 * (превью целей, подсказки сокращений, зум по колонке) не работает, а их
 * тумблеры в настройках неактивны. Функции включаются вместе с режимом, и
 * каждую из них можно выключить отдельно.
 *
 * Настройка `viewer.crossrefPreview` хранит именно состояние режима:
 * по умолчанию режим выключен, и документ читается как обычный.
 */
export function scientificModeOn(enabled: boolean): boolean {
  return enabled;
}

/** Что человек знает о текущем режиме. */
export interface ModeInfo {
  /** Как режим зовут в интерфейсе — ключ надписи. */
  label: MessageKey;
  /** Значок чипа. */
  icon: LucideIcon;
  /** Что делает мышь в этом режиме: это и есть подсказка при наведении. */
  hint: MessageKey;
  /**
   * Временный режим: его включают, а потом из него выходят. У временного
   * режима есть чем закончить, и выход стоит в меню чипа.
   */
  temporary: boolean;
  /**
   * Вид режима: у него есть свои настройки, и они живут в меню чипа.
   * Один переключатель на все режимы — новый вид добавляется здесь.
   */
  variant: 'block' | 'highlight' | 'link' | 'qr' | 'replace' | 'none';
  /** Редактор, если режим редакторский: его настройки меняются в меню. */
  editor?: EditorOnPage;
}

/**
 * Режимы указателя: что делает мышь, когда она над листом.
 *
 * «Рука» и «Выделение» — обычное состояние, из него не выходят: человек не
 * «включал» их, он просто смотрит документ. Остальные режимы включают и
 * потом выключают.
 */
export type PointerMode = Exclude<PointerTool, 'edit'>;

const POINTER_MODES: Record<PointerMode, ModeInfo> = {
  hand: {
    label: 'shell.mode.hand.label',
    icon: Hand,
    hint: 'shell.mode.hand.hint',
    temporary: false,
    variant: 'none',
  },
  select: {
    label: 'shell.mode.select.label',
    icon: MousePointer2,
    hint: 'shell.mode.select.hint',
    temporary: false,
    variant: 'none',
  },
  snapshot: {
    label: 'shell.mode.snapshot.label',
    icon: Crop,
    hint: 'shell.mode.snapshot.hint',
    temporary: true,
    variant: 'none',
  },
  highlight: {
    label: 'shell.mode.highlight.label',
    icon: Highlighter,
    hint: 'shell.mode.highlight.hint',
    temporary: true,
    variant: 'highlight',
  },
  pen: {
    label: 'shell.mode.pen.label',
    icon: Pencil,
    hint: 'shell.mode.pen.hint',
    temporary: true,
    variant: 'none',
  },
  eraser: {
    label: 'shell.mode.eraser.label',
    icon: Eraser,
    hint: 'shell.mode.eraser.hint',
    temporary: true,
    variant: 'none',
  },
  redact: {
    label: 'shell.mode.redact.label',
    icon: Square,
    hint: 'shell.mode.redact.hint',
    temporary: true,
    variant: 'none',
  },
  rect: {
    label: 'shell.mode.rect.label',
    icon: RectangleHorizontal,
    hint: 'shell.mode.rect.hint',
    temporary: true,
    variant: 'none',
  },
  ellipse: {
    label: 'shell.mode.ellipse.label',
    icon: Circle,
    hint: 'shell.mode.ellipse.hint',
    temporary: true,
    variant: 'none',
  },
  note: {
    label: 'shell.mode.note.label',
    icon: MessageSquarePlus,
    hint: 'shell.mode.note.hint',
    temporary: true,
    variant: 'none',
  },
  link: {
    label: 'shell.mode.link.label',
    icon: Link2,
    hint: 'shell.mode.link.hint',
    temporary: true,
    variant: 'link',
  },
  qr: {
    label: 'shell.mode.qr.label',
    icon: QrCode,
    // Коды ищутся в рамке: искать их на каждой странице при прокрутке
    // дорого, а листов без кодов — подавляющее большинство.
    hint: 'shell.mode.qr.hint',
    temporary: true,
    variant: 'qr',
  },
};

/**
 * Пояснение режима указателя — для подсказки кнопки в ленте.
 *
 * Кнопка на ленте видна всегда, а чип показывает пояснение только у активного
 * режима. Текст один на оба места: копия в ленте разошлась бы с чипом сразу.
 */
export function pointerHint(
  tool: PointerMode,
  style: Pick<MarkupStyle, 'highlightMode' | 'linkMode'>,
): MessageKey {
  // Маркер, прилипающий к тексту, работает иначе: выделяют слово, а не ведут
  // рамку, — и подсказка должна говорить об этом.
  if (tool === 'highlight' && style.highlightMode === 'text') {
    return 'shell.mode.highlight.hintText';
  }
  // То же у ссылки: в режиме «выделение» рамку не тянут.
  if (tool === 'link' && style.linkMode === 'text') {
    return 'shell.mode.link.hintText';
  }
  return POINTER_MODES[tool].hint;
}

/**
 * Название режима указателя — для кнопки в ленте.
 *
 * Лента и чип показывают одно и то же название, но по разные стороны от
 * activeMode: чип берёт его оттуда, лента — отсюда. Своя копия названия
 * в двух файлах однажды разошлась бы.
 */
export function pointerLabel(tool: PointerMode): MessageKey {
  return POINTER_MODES[tool].label;
}

/**
 * Режимы редактора: что делает мышь в режиме правки.
 *
 * Название различает два разных «текста» на ленте: тот, что набирают
 * (рамка или «машинка»), и тот, что правят в готовом документе. «Добавить
 * правку» значит одно и то же и на ленте, и в чипе.
 */
function editorMode(action: EditorAction, options: EditorOptions, editor: EditorOnPage): ModeInfo {
  switch (action) {
    case 'block':
      return {
        label: 'shell.mode.block.label',
        icon: StickyNote,
        // «Машинка» и рамка ведут себя по-разному, и подсказка тоже.
        hint:
          options.blockStyle === 'typewriter'
            ? 'shell.mode.block.hintTypewriter'
            : 'shell.mode.block.hintFrame',
        temporary: true,
        variant: 'block',
        editor,
      };
    case 'replace':
      return {
        label: 'shell.mode.replace.label',
        icon: FilePenLine,
        hint: 'shell.mode.replace.hint',
        temporary: true,
        variant: 'replace',
        editor,
      };
    case 'image':
      return {
        label: 'shell.mode.image.label',
        icon: Images,
        hint: 'shell.mode.image.hint',
        temporary: true,
        variant: 'none',
        editor,
      };
    case 'review':
      return {
        label: 'shell.mode.review.label',
        icon: Square,
        hint: 'shell.mode.review.hint',
        temporary: true,
        variant: 'none',
        editor,
      };
  }
}

/**
 * Что показывает чип: название режима, значок и пояснение.
 *
 * Редактор важнее указателя: пока открыт редактор, мышь правит документ, а
 * не двигает его, — и называть это «Выделением» было бы враньём.
 */
export function activeMode(view: {
  tool: PointerTool;
  editorOnPage: EditorOnPage | null;
  markupStyle: MarkupStyle;
}): ModeInfo {
  const editor = view.tool === 'edit' ? view.editorOnPage : null;
  if (editor) return editorMode(editor.action, editor.options, editor);

  // Редактор выключили, а инструмент остался прежним: мышь снова выделяет
  // текст, и называть это «Правкой текста» было бы враньём.
  const tool = view.tool === 'edit' ? 'select' : view.tool;
  return { ...POINTER_MODES[tool], hint: pointerHint(tool, view.markupStyle) };
}
