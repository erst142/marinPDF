/**
 * Каталог инструментов — единственный источник правды о том, что умеет
 * приложение.
 *
 * Ленты меню, поиск по командам и панель инструментов строятся из этого
 * списка. Добавить инструмент — значит дописать сюда запись и сопоставить ей
 * компонент в `ToolHost`; ничего больше править не нужно.
 */

import type { LucideIcon } from 'lucide-react';
import {
  ArrowLeftRight,
  BookLock,
  Braces,
  Circle,
  Combine,
  Crop,
  Eraser,
  FileDown,
  FilePenLine,
  FileSpreadsheet,
  FileText,
  FileType2,
  FileX,
  Files,
  Hash,
  Highlighter,
  Image,
  ImagePlus,
  MessagesSquare,
  MessageSquarePlus,
  KeyRound,
  LayoutGrid,
  Link2,
  ListOrdered,
  Pencil,
  Minimize2,
  Presentation,
  QrCode,
  RectangleHorizontal,
  RotateCw,
  ScanLine,
  Languages,
  ScanText,
  Scissors,
  Send,
  ShieldCheck,
  Signature,
  Sparkles,
  Square,
  Stamp,
  StickyNote,
  Table,
  Trash2,
  Unlock,
  WandSparkles,
  Wrench,
} from 'lucide-react';

import type { MessageKey } from '../lang/areas';
import type { Translate } from '../lang/core';
import type { EditorAction, PointerTool } from './view';

/**
 * Вкладки ленты.
 *
 * Порядок здесь — порядок в верхней строке, и он не случаен: слева то, чем
 * пользуются в каждом сеансе, справа — то, за чем приходят изредка.
 *
 * `home` и `comments` собраны в ленте вручную: там живут не инструменты, а
 * режимы указателя, масштаб и палитра разметки — у них нет ни панели, ни
 * записи в каталоге.
 */
export type TabId =
  | 'home'
  | 'organize'
  | 'edit'
  | 'convert'
  | 'protect'
  | 'optimize'
  | 'data';

export interface TabInfo {
  id: TabId;
  /** Название вкладки — ключ надписи. */
  label: MessageKey;
  /** Что лежит на вкладке — подсказка при наведении на её название. */
  hint: MessageKey;
}

export const TABS: TabInfo[] = [
  {
    id: 'home',
    label: 'catalog.tab.home.label',
    hint: 'catalog.tab.home.hint',
  },
  {
    id: 'organize',
    label: 'catalog.tab.organize.label',
    hint: 'catalog.tab.organize.hint',
  },
  {
    id: 'edit',
    label: 'catalog.tab.edit.label',
    hint: 'catalog.tab.edit.hint',
  },
  {
    id: 'convert',
    label: 'catalog.tab.convert.label',
    hint: 'catalog.tab.convert.hint',
  },
  {
    id: 'protect',
    label: 'catalog.tab.protect.label',
    hint: 'catalog.tab.protect.hint',
  },
  {
    id: 'optimize',
    label: 'catalog.tab.optimize.label',
    hint: 'catalog.tab.optimize.hint',
  },
  {
    id: 'data',
    label: 'catalog.tab.data.label',
    hint: 'catalog.tab.data.hint',
  },
];

/**
 * Действия палитры, у которых нет ни панели инструмента, ни режима.
 *
 * Обработчик у каждого один: и лента, и палитра зовут его по одному адресу,
 * а правило работы не расходится.
 */
export type ToolAction = 'addresses' | 'form-fields' | 'insert-image';

export interface ToolInfo {
  id: string;
  tab: TabId;
  /** Заголовок кнопки в ленте. */
  label: MessageKey;
  /** Полное название — в заголовке панели и в поиске. */
  title: MessageKey;
  description: MessageKey;
  icon: LucideIcon;
  /** Цвет значка: помогает различать группы с одного взгляда. */
  tone: string;
  /** Инструменту нужен открытый документ. */
  needsDocument: boolean;
  /** Группа внутри вкладки — между группами рисуется разделитель. */
  group: MessageKey;
  /**
   * Вместо панели инструмента открыть окно поверх документа.
   *
   * Так устроен «Органайзер страниц»: переставлять страницы в узкой полосе
   * слева неудобно, а в отдельном окне виден весь документ. Эскизы в левой
   * панели остаются для быстрой навигации и правки по одной странице.
   */
  window?: 'page-organizer';
  /**
   * Показывать кнопку в ленте. По умолчанию да.
   *
   * `false` ставится тем инструментам, чью работу уже делает что-то более
   * прямое — например, поворот и удаление страниц переехали на миниатюры и в
   * меню по правой кнопке. Из каталога они не исчезают: в палитре по Ctrl+K
   * их по-прежнему находят по названию, и панель открывается.
   */
  ribbon?: boolean;
  keywords?: string[];
  /**
   * Вместо панели инструмента включить режим указателя.
   *
   * Так в палитру попадают снимок, маркер, карандаш и ластик: у них нет
   * панели, и в общем списке инструментов им места нет, а найти их по
   * Ctrl+K надо.
   */
  mode?: PointerTool;
  /**
   * Вместо панели инструмента включить режим правки документа.
   *
   * Тот же случай, что и `mode`, но для редактора: «Новый текст», «Правка
   * текста», «Картинки».
   */
  editor?: EditorAction;
  /**
   * Действие, которому нет ни панели, ни режима.
   *
   * Так устроены «Адреса», «Заполнить формы» и «Вставить картинку»: они
   * делают что-то сразу, и в палитре по Ctrl+K их тоже надо находить.
   */
  action?: ToolAction;
}

/**
 * Главное действие инструмента — подпись кнопки в панели.
 *
 * У большинства инструментов глагол совпадает с подписью на кнопке ленты, но
 * не у всех: «В Word» — это куда конвертировать, а действие — «Конвертировать».
 * Раньше каждая панель придумывала подпись сама, и у одного и того же
 * действия получалось шестнадцать разных слов.
 */
const ACTIONS: Record<string, MessageKey> = {
  'scanner': 'catalog.action.scan',
  'translate': 'catalog.action.translate',
  'images-to-pdf': 'catalog.action.convert',
  'office-to-pdf': 'catalog.action.convert',
  'html-to-pdf': 'catalog.action.convert',
  'to-docx': 'catalog.action.convert',
  'to-xlsx': 'catalog.action.convert',
  'to-pptx': 'catalog.action.convert',
  'to-text': 'catalog.action.convert',
  'to-pdfa': 'catalog.action.pdfa',
  'watermark': 'catalog.action.watermark',
  'page-numbers': 'catalog.action.pageNumbers',
  'bates': 'catalog.action.bates',
  'protect': 'catalog.action.protect',
  'shredder': 'catalog.action.shredder',
  'tables': 'catalog.action.tables',
  'batch': 'catalog.action.batch',
  'blank-pages': 'catalog.action.blankPages',
};

/** Глагол главного действия инструмента. */
export function actionOf(id: string): MessageKey {
  const tool = TOOLS.find((item) => item.id === id);
  return ACTIONS[id] ?? tool?.label ?? 'catalog.action.run';
}

export const TOOLS: ToolInfo[] = [
  {
    id: 'merge',
    tab: 'organize',
    label: 'catalog.tool.merge.label',
    title: 'catalog.tool.merge.title',
    description: 'catalog.tool.merge.description',
    icon: Combine,
    tone: 'text-accent-soft-fg',
    needsDocument: false,
    group: 'catalog.group.documents',
    keywords: ['слить', 'соединить', 'merge'],
  },
  {
    id: 'split',
    tab: 'organize',
    label: 'catalog.tool.split.label',
    title: 'catalog.tool.split.title',
    description: 'catalog.tool.split.description',
    icon: Scissors,
    tone: 'text-warning-fg',
    needsDocument: true,
    group: 'catalog.group.documents',
    keywords: ['split', 'разрезать'],
  },
  {
    id: 'organize',
    tab: 'organize',
    label: 'catalog.tool.organize.label',
    title: 'catalog.tool.organize.title',
    description: 'catalog.tool.organize.description',
    icon: LayoutGrid,
    tone: 'text-accent-soft-fg',
    needsDocument: true,
    group: 'catalog.group.pages',
    window: 'page-organizer',
    keywords: [
      'порядок',
      'переставить',
      'переместить',
      'дублировать',
      'эскизы',
      'органайзер',
      'страницы',
      'сетка',
    ],
  },
  {
    id: 'scanner',
    tab: 'organize',
    label: 'catalog.tool.scanner.label',
    title: 'catalog.tool.scanner.title',
    description: 'catalog.tool.scanner.description',
    icon: ScanLine,
    tone: 'text-accent-soft-fg',
    needsDocument: false,
    group: 'catalog.group.sources',
    keywords: ['скан', 'фото', 'wia', 'камера', 'оцифровка', 'lens'],
  },
  {
    id: 'delete-pages',
    tab: 'organize',
    label: 'catalog.tool.delete-pages.label',
    title: 'catalog.tool.delete-pages.title',
    description: 'catalog.tool.delete-pages.description',
    icon: Trash2,
    tone: 'text-danger-fg',
    needsDocument: true,
    group: 'catalog.group.pages',
    ribbon: false,
  },
  {
    id: 'rotate',
    tab: 'organize',
    label: 'catalog.tool.rotate.label',
    title: 'catalog.tool.rotate.title',
    description: 'catalog.tool.rotate.description',
    icon: RotateCw,
    tone: 'text-accent-soft-fg',
    needsDocument: true,
    group: 'catalog.group.pages',
    ribbon: false,
  },

  {
    id: 'blank-pages',
    tab: 'organize',
    label: 'catalog.tool.blank-pages.label',
    title: 'catalog.tool.blank-pages.title',
    description: 'catalog.tool.blank-pages.description',
    icon: FileX,
    tone: 'text-danger-fg',
    needsDocument: true,
    group: 'catalog.group.pages',
    keywords: ['пустые', 'blank', 'лишние страницы', 'удалить'],
  },
  {
    id: 'compress',
    tab: 'optimize',
    label: 'catalog.tool.compress.label',
    title: 'catalog.tool.compress.title',
    description: 'catalog.tool.compress.description',
    icon: Minimize2,
    tone: 'text-warning-fg',
    needsDocument: true,
    group: 'catalog.group.size',
    keywords: ['уменьшить', 'compress'],
  },
  {
    id: 'repair',
    tab: 'optimize',
    label: 'catalog.tool.repair.label',
    title: 'catalog.tool.repair.title',
    description: 'catalog.tool.repair.description',
    icon: Wrench,
    tone: 'text-success-fg',
    needsDocument: true,
    group: 'catalog.group.structure',
  },
  {
    id: 'ocr',
    tab: 'optimize',
    label: 'catalog.tool.ocr.label',
    title: 'catalog.tool.ocr.title',
    description: 'catalog.tool.ocr.description',
    icon: ScanText,
    tone: 'text-accent-soft-fg',
    needsDocument: true,
    group: 'catalog.group.text',
    keywords: ['ocr', 'скан', 'tesseract'],
  },

  {
    id: 'translate',
    tab: 'optimize',
    label: 'catalog.tool.translate.label',
    title: 'catalog.tool.translate.title',
    description: 'catalog.tool.translate.description',
    icon: Languages,
    tone: 'text-accent-soft-fg',
    needsDocument: true,
    group: 'catalog.group.text',
    keywords: ['перевод', 'translate', 'deepl', 'язык', 'английский'],
  },
  {
    id: 'images-to-pdf',
    tab: 'convert',
    label: 'catalog.tool.images-to-pdf.label',
    title: 'catalog.tool.images-to-pdf.title',
    description: 'catalog.tool.images-to-pdf.description',
    icon: Image,
    tone: 'text-accent-soft-fg',
    needsDocument: false,
    group: 'catalog.group.toPdf',
  },
  {
    id: 'office-to-pdf',
    tab: 'convert',
    label: 'catalog.tool.office-to-pdf.label',
    title: 'catalog.tool.office-to-pdf.title',
    description: 'catalog.tool.office-to-pdf.description',
    icon: FileType2,
    tone: 'text-accent-soft-fg',
    needsDocument: false,
    group: 'catalog.group.toPdf',
  },
  {
    id: 'html-to-pdf',
    tab: 'convert',
    label: 'catalog.tool.html-to-pdf.label',
    title: 'catalog.tool.html-to-pdf.title',
    description: 'catalog.tool.html-to-pdf.description',
    icon: Braces,
    tone: 'text-accent-soft-fg',
    needsDocument: false,
    group: 'catalog.group.toPdf',
  },
  {
    // «Извлечь» и «В картинки» были двумя кнопками, а делали одно и то же:
    // брали диапазон страниц и складывали его в файлы. Разница была только в
    // формате на выходе — а формат это выбор внутри инструмента, а не повод
    // заводить второй. Теперь дверь одна, а PDF или картинки решается
    // переключателем.
    id: 'extract',
    tab: 'convert',
    label: 'catalog.tool.extract.label',
    title: 'catalog.tool.extract.title',
    description: 'catalog.tool.extract.description',
    icon: Files,
    tone: 'text-success-fg',
    needsDocument: true,
    group: 'catalog.group.fromPdf',
    keywords: ['в картинки', 'в изображения', 'png', 'jpeg', 'jpg', 'webp', 'tiff', 'растр'],
  },
  {
    id: 'to-docx',
    tab: 'convert',
    label: 'catalog.tool.to-docx.label',
    title: 'catalog.tool.to-docx.title',
    description: 'catalog.tool.to-docx.description',
    icon: FileText,
    tone: 'text-accent-soft-fg',
    needsDocument: true,
    group: 'catalog.group.fromPdf',
  },
  {
    id: 'to-xlsx',
    tab: 'convert',
    label: 'catalog.tool.to-xlsx.label',
    title: 'catalog.tool.to-xlsx.title',
    description: 'catalog.tool.to-xlsx.description',
    icon: FileSpreadsheet,
    tone: 'text-success-fg',
    needsDocument: true,
    group: 'catalog.group.fromPdf',
  },
  {
    id: 'to-pptx',
    tab: 'convert',
    label: 'catalog.tool.to-pptx.label',
    title: 'catalog.tool.to-pptx.title',
    description: 'catalog.tool.to-pptx.description',
    icon: Presentation,
    tone: 'text-warning-fg',
    needsDocument: true,
    group: 'catalog.group.fromPdf',
  },
  {
    id: 'to-text',
    tab: 'convert',
    label: 'catalog.tool.to-text.label',
    title: 'catalog.tool.to-text.title',
    description: 'catalog.tool.to-text.description',
    icon: FileDown,
    tone: 'text-secondary',
    needsDocument: true,
    group: 'catalog.group.fromPdf',
  },
  {
    id: 'to-pdfa',
    tab: 'convert',
    label: 'catalog.tool.to-pdfa.label',
    title: 'catalog.tool.to-pdfa.title',
    description: 'catalog.tool.to-pdfa.description',
    icon: BookLock,
    tone: 'text-accent-soft-fg',
    needsDocument: true,
    group: 'catalog.group.fromPdf',
  },

  // «Редактировать текст» и «Правка картинок» в каталоге нет: это режимы на
  // листе, а не панели. В ленте их кнопки собраны руками (`Ribbon.tsx`:
  // нажатая кнопка горит, пока режим включён), а в палитре по Ctrl+K
  // представляют `mode-replace` и `mode-images` — одна запись на действие,
  // иначе в списке было бы по две одинаковые строки. Идентификаторы
  // `edit-text` и `edit-images` остались в `ToolHost` на случай сохранённых
  // ссылок.
  {
    id: 'review',
    tab: 'home',
    label: 'catalog.tool.review.label',
    title: 'catalog.tool.review.title',
    description: 'catalog.tool.review.description',
    icon: MessagesSquare,
    tone: 'text-warning-fg',
    needsDocument: true,
    group: 'catalog.group.edit',
    ribbon: false,
    keywords: ['примечание', 'комментарий', 'правки', 'рецензия', 'word', 'замечания', 'аннотации'],
  },
  {
    id: 'signature',
    tab: 'edit',
    label: 'catalog.tool.signature.label',
    title: 'catalog.tool.signature.title',
    description: 'catalog.tool.signature.description',
    icon: Signature,
    tone: 'text-accent-soft-fg',
    needsDocument: true,
    group: 'catalog.group.edit',
    ribbon: false,
    keywords: ['подпись', 'signature', 'рукописная', 'автограф', 'фото подписи'],
  },
  {
    id: 'qr-links',
    tab: 'edit',
    label: 'catalog.tool.qr-links.label',
    title: 'catalog.tool.qr-links.title',
    description: 'catalog.tool.qr-links.description',
    icon: QrCode,
    tone: 'text-accent-soft-fg',
    needsDocument: true,
    group: 'catalog.group.links',
    ribbon: false,
    keywords: ['qr', 'qr-код', 'код', 'ссылка', 'гиперссылка', 'qr code'],
  },

  {
    id: 'watermark',
    tab: 'edit',
    label: 'catalog.tool.watermark.label',
    title: 'catalog.tool.watermark.title',
    description: 'catalog.tool.watermark.description',
    icon: Stamp,
    tone: 'text-accent-soft-fg',
    needsDocument: true,
    group: 'catalog.group.overlay',
  },
  {
    id: 'page-numbers',
    tab: 'edit',
    label: 'catalog.tool.page-numbers.label',
    title: 'catalog.tool.page-numbers.title',
    description: 'catalog.tool.page-numbers.description',
    icon: ListOrdered,
    tone: 'text-accent-soft-fg',
    needsDocument: true,
    group: 'catalog.group.overlay',
  },
  {
    id: 'bates',
    tab: 'edit',
    label: 'catalog.tool.bates.label',
    title: 'catalog.tool.bates.title',
    description: 'catalog.tool.bates.description',
    icon: Hash,
    tone: 'text-warning-fg',
    needsDocument: false,
    group: 'catalog.group.overlay',
    keywords: ['юридический', 'опись'],
  },
  {
    id: 'crop',
    tab: 'edit',
    label: 'catalog.tool.crop.label',
    title: 'catalog.tool.crop.title',
    description: 'catalog.tool.crop.description',
    icon: Crop,
    tone: 'text-accent-soft-fg',
    needsDocument: true,
    group: 'catalog.group.geometry',
  },

  {
    id: 'protect',
    tab: 'protect',
    label: 'catalog.tool.protect.label',
    title: 'catalog.tool.protect.title',
    description: 'catalog.tool.protect.description',
    icon: KeyRound,
    tone: 'text-danger-fg',
    needsDocument: true,
    group: 'catalog.group.access',
  },
  {
    id: 'unlock',
    tab: 'protect',
    label: 'catalog.tool.unlock.label',
    title: 'catalog.tool.unlock.title',
    description: 'catalog.tool.unlock.description',
    icon: Unlock,
    tone: 'text-success-fg',
    needsDocument: true,
    group: 'catalog.group.access',
  },
  {
    id: 'redact',
    tab: 'protect',
    label: 'catalog.tool.redact.label',
    title: 'catalog.tool.redact.title',
    description: 'catalog.tool.redact.description',
    icon: Eraser,
    tone: 'text-warning-fg',
    needsDocument: true,
    group: 'catalog.group.privacy',
    keywords: ['снилс', 'паспорт', 'redaction', 'пдн'],
  },
  {
    id: 'shredder',
    tab: 'protect',
    label: 'catalog.tool.shredder.label',
    title: 'catalog.tool.shredder.title',
    description: 'catalog.tool.shredder.description',
    icon: ShieldCheck,
    tone: 'text-accent-soft-fg',
    needsDocument: true,
    group: 'catalog.group.privacy',
    keywords: ['exif', 'xmp', 'следы'],
  },
  {
    id: 'transfer',
    tab: 'protect',
    label: 'catalog.tool.transfer.label',
    title: 'catalog.tool.transfer.title',
    description: 'catalog.tool.transfer.description',
    icon: Send,
    tone: 'text-accent-soft-fg',
    needsDocument: false,
    group: 'catalog.group.privacy',
    keywords: ['p2p', 'croc', 'передача'],
  },

  {
    id: 'tables',
    tab: 'data',
    label: 'catalog.tool.tables.label',
    title: 'catalog.tool.tables.title',
    description: 'catalog.tool.tables.description',
    icon: Table,
    tone: 'text-success-fg',
    needsDocument: true,
    group: 'catalog.group.extraction',
    keywords: ['csv', 'json', 'данные'],
  },
  {
    id: 'diff',
    tab: 'data',
    label: 'catalog.tool.diff.label',
    title: 'catalog.tool.diff.title',
    description: 'catalog.tool.diff.description',
    icon: ArrowLeftRight,
    tone: 'text-warning-fg',
    needsDocument: true,
    group: 'catalog.group.analysis',
    keywords: ['diff', 'различия', 'версии'],
  },

  {
    id: 'batch',
    tab: 'data',
    label: 'catalog.tool.batch.label',
    title: 'catalog.tool.batch.title',
    description: 'catalog.tool.batch.description',
    icon: Sparkles,
    tone: 'text-accent-soft-fg',
    needsDocument: false,
    group: 'catalog.group.batch',
    keywords: ['batch', 'массово', 'папка'],
  },
];

export function toolsForTab(tab: TabId): ToolInfo[] {
  return TOOLS.filter((tool) => tool.tab === tab);
}

/** Инструменты вкладки, разложенные по группам — ровно в том порядке, что в каталоге. */
export function ribbonGroups(tab: TabId): { title: MessageKey; tools: ToolInfo[] }[] {
  const groups: { title: MessageKey; tools: ToolInfo[] }[] = [];
  for (const tool of TOOLS) {
    if (tool.tab !== tab || tool.ribbon === false) continue;
    const existing = groups.find((group) => group.title === tool.group);
    if (existing) existing.tools.push(tool);
    else groups.push({ title: tool.group, tools: [tool] });
  }
  return groups;
}

export function findTool(id: string): ToolInfo | undefined {
  return TOOLS.find((tool) => tool.id === id);
}

/**
 * Режимы указателя и правки — для палитры.
 *
 * Лента собирает их руками: у них нет ни панели, ни записи в общем списке
 * инструментов. Но в палитре им быть надо: человек помнит, что хотел
 * «снимок», а на ленте кнопка «Снимок» — и в палитре по Ctrl+K его нет.
 * Значит, искомое действие надо искать в другом месте — и не находят.
 *
 * Лента при этом остаётся ручной: режимы указателя стоят в своих группах, а
 * не в общем списке инструментов с панелями.
 */
export const MODES: ToolInfo[] = [
  {
    id: 'mode-snapshot',
    tab: 'home',
    label: 'catalog.tool.mode-snapshot.label',
    title: 'catalog.tool.mode-snapshot.title',
    description: 'catalog.tool.mode-snapshot.description',
    icon: Crop,
    tone: 'text-accent-soft-fg',
    needsDocument: true,
    group: 'catalog.group.pointer',
    mode: 'snapshot',
    keywords: ['снимок', 'картинка', 'буфер', 'png', 'скопировать'],
  },
  {
    id: 'mode-highlight',
    tab: 'home',
    label: 'catalog.tool.mode-highlight.label',
    title: 'catalog.tool.mode-highlight.title',
    description: 'catalog.tool.mode-highlight.description',
    icon: Highlighter,
    tone: 'text-accent-soft-fg',
    needsDocument: true,
    group: 'catalog.group.markup',
    mode: 'highlight',
    keywords: ['маркер', 'подсветка', 'выделить', 'highlight'],
  },
  {
    id: 'mode-pen',
    tab: 'home',
    label: 'catalog.tool.mode-pen.label',
    title: 'catalog.tool.mode-pen.title',
    description: 'catalog.tool.mode-pen.description',
    icon: Pencil,
    tone: 'text-accent-soft-fg',
    needsDocument: true,
    group: 'catalog.group.markup',
    mode: 'pen',
    keywords: ['карандаш', 'рисовать', 'штрих', 'ink'],
  },
  {
    id: 'mode-eraser',
    tab: 'home',
    label: 'catalog.tool.mode-eraser.label',
    title: 'catalog.tool.mode-eraser.title',
    description: 'catalog.tool.mode-eraser.description',
    icon: Eraser,
    tone: 'text-accent-soft-fg',
    needsDocument: true,
    group: 'catalog.group.markup',
    mode: 'eraser',
    keywords: ['ластик', 'стереть', 'удалить разметку'],
  },
  {
    id: 'mode-redact',
    tab: 'home',
    label: 'catalog.tool.mode-redact.label',
    title: 'catalog.tool.mode-redact.title',
    description: 'catalog.tool.mode-redact.description',
    icon: Stamp,
    tone: 'text-danger-fg',
    needsDocument: true,
    group: 'catalog.group.markup',
    mode: 'redact',
    keywords: ['замазать', 'цензура', 'удалить текст', 'redact'],
  },
  {
    id: 'mode-rect',
    tab: 'home',
    label: 'catalog.tool.mode-rect.label',
    title: 'catalog.tool.mode-rect.title',
    description: 'catalog.tool.mode-rect.description',
    icon: RectangleHorizontal,
    tone: 'text-accent-soft-fg',
    needsDocument: true,
    group: 'catalog.group.markup',
    mode: 'rect',
    keywords: ['прямоугольник', 'фигура', 'рамка', 'контур', 'заливка'],
  },
  {
    id: 'mode-ellipse',
    tab: 'home',
    label: 'catalog.tool.mode-ellipse.label',
    title: 'catalog.tool.mode-ellipse.title',
    description: 'catalog.tool.mode-ellipse.description',
    icon: Circle,
    tone: 'text-accent-soft-fg',
    needsDocument: true,
    group: 'catalog.group.markup',
    mode: 'ellipse',
    keywords: ['круг', 'эллипс', 'фигура', 'контур', 'заливка'],
  },
  {
    id: 'mode-note',
    tab: 'edit',
    label: 'catalog.tool.mode-note.label',
    title: 'catalog.tool.mode-note.title',
    description: 'catalog.tool.mode-note.description',
    icon: MessageSquarePlus,
    tone: 'text-warning-fg',
    needsDocument: true,
    group: 'catalog.group.review',
    mode: 'note',
    keywords: ['примечание', 'комментарий', 'заметка', 'правка'],
  },
  {
    id: 'mode-text',
    tab: 'edit',
    label: 'catalog.tool.mode-text.label',
    title: 'catalog.tool.mode-text.title',
    description: 'catalog.tool.mode-text.description',
    icon: StickyNote,
    tone: 'text-accent-soft-fg',
    needsDocument: true,
    group: 'catalog.group.textEdit',
    editor: 'block',
    keywords: ['текст', 'рамка', 'блок', 'написать', 'машинка'],
  },
  {
    id: 'mode-replace',
    tab: 'edit',
    label: 'catalog.tool.mode-replace.label',
    title: 'catalog.tool.mode-replace.title',
    description: 'catalog.tool.mode-replace.description',
    icon: FilePenLine,
    tone: 'text-accent-soft-fg',
    needsDocument: true,
    group: 'catalog.group.textEdit',
    editor: 'replace',
    keywords: [
      'правка текста',
      'исправить',
      'заменить строку',
      'редактор',
      'изменить текст',
      'опечатка',
      'вставить текст',
      'шрифт',
      'кегль',
      'calibri',
      'times',
    ],
  },
  {
    id: 'mode-images',
    tab: 'edit',
    label: 'catalog.tool.mode-images.label',
    title: 'catalog.tool.mode-images.title',
    description: 'catalog.tool.mode-images.description',
    icon: Image,
    tone: 'text-success-fg',
    needsDocument: true,
    group: 'catalog.group.textEdit',
    editor: 'image',
    keywords: [
      'картинки',
      'изображение',
      'заменить',
      'вытащить',
      'редактор',
      'логотип',
      'фото',
      'извлечь',
      'вставить',
      'удалить картинку',
    ],
  },

  // Действия с ленты, у которых нет ни панели, ни режима: они делают
  // что-то сразу, и в палитре их тоже надо находить по Ctrl+K.
  {
    id: 'addresses',
    tab: 'home',
    label: 'catalog.tool.addresses.label',
    title: 'catalog.tool.addresses.title',
    description: 'catalog.tool.addresses.description',
    icon: WandSparkles,
    tone: 'text-accent-soft-fg',
    needsDocument: true,
    group: 'catalog.group.links',
    action: 'addresses',
    keywords: ['адреса', 'адрес', 'ссылки', 'ссылка', 'гиперссылка', 'autolink', 'url'],
  },
  {
    id: 'mode-link',
    tab: 'edit',
    label: 'catalog.tool.mode-link.label',
    title: 'catalog.tool.mode-link.title',
    description: 'catalog.tool.mode-link.description',
    icon: Link2,
    tone: 'text-accent-soft-fg',
    needsDocument: true,
    group: 'catalog.group.links',
    mode: 'link',
    keywords: ['ссылка', 'ссылки', 'гиперссылка', 'адрес', 'link', 'url'],
  },
  {
    id: 'form-fields',
    tab: 'home',
    label: 'catalog.tool.form-fields.label',
    title: 'catalog.tool.form-fields.title',
    description: 'catalog.tool.form-fields.description',
    icon: FileText,
    tone: 'text-success-fg',
    needsDocument: true,
    group: 'catalog.group.textEdit',
    action: 'form-fields',
    keywords: ['форма', 'формы', 'поля', 'acroform', 'заполнить'],
  },
  {
    id: 'insert-image',
    tab: 'home',
    label: 'catalog.tool.insert-image.label',
    title: 'catalog.tool.insert-image.title',
    description: 'catalog.tool.insert-image.description',
    icon: ImagePlus,
    tone: 'text-success-fg',
    needsDocument: true,
    group: 'catalog.group.textEdit',
    action: 'insert-image',
    keywords: ['картинка', 'картинку', 'изображение', 'вставить', 'png', 'jpeg', 'jpg', 'фото'],
  },
  {
    id: 'add-review',
    tab: 'edit',
    label: 'catalog.tool.add-review.label',
    title: 'catalog.tool.add-review.title',
    description: 'catalog.tool.add-review.description',
    icon: Square,
    tone: 'text-danger-fg',
    needsDocument: true,
    group: 'catalog.group.review',
    editor: 'review',
    keywords: ['область', 'примечание', 'пометка', 'рецензирование', 'рецензия', 'review'],
  },
];

/** Поиск по названию, описанию и ключевым словам. */
export function searchTools(query: string, translate: Translate): ToolInfo[] {
  // В описаниях стоят неразрывные пробелы после предлогов, а человек
  // набирает обычные: перед сравнением их надо привести к одному виду.
  const plain = (value: string) => value.replace(/\u00A0/g, ' ').toLowerCase();
  const needle = plain(query.trim());
  if (!needle) return [];
  return [...TOOLS, ...MODES].filter((tool) =>
    plain(
      [
        translate(tool.label),
        translate(tool.title),
        translate(tool.description),
        ...(tool.keywords ?? []),
      ].join(' '),
    ).includes(needle),
  );
}
