/**
 * Состояние просмотра: масштаб, режим страниц, активный инструмент указателя.
 *
 * Живёт отдельно от хранилища документов намеренно. Документы — это данные,
 * которые приходят из ядра; просмотр — это то, как пользователь на них
 * смотрит. Смешивать их в одном редьюсере значило бы перерисовывать список
 * вкладок на каждое движение колеса мыши.
 */

import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from 'react';

import type { QrCodeHit, RedactionHit, SearchHit } from '../api/types';
import { fontCss, fontName } from './fonts';
import { modalOpen, topModal } from './modals';
import { useSettings } from './settings';

/**
 * Сколько точек экрана в точке CSS — с подпиской на смену.
 *
 * Меняется, когда окно переезжает на монитор с другим масштабом Windows.
 * Отдельного события у `devicePixelRatio` нет; запрос `resolution`,
 * совпадающий с текущим значением, срабатывает при уходе с него — и ставится
 * заново уже на новое.
 */
export function useDevicePixelRatio(): number {
  const [ratio, setRatio] = useState(() => window.devicePixelRatio || 1);
  useEffect(() => {
    let query: MediaQueryList | null = null;
    const watch = () => {
      query?.removeEventListener('change', watch);
      const current = window.devicePixelRatio || 1;
      setRatio(current);
      query = window.matchMedia(`(resolution: ${current}dppx)`);
      query.addEventListener('change', watch);
    };
    watch();
    return () => query?.removeEventListener('change', watch);
  }, []);
  return ratio;
}

/** Как разложены страницы в области просмотра. */
export type PageLayout = 'continuous' | 'single' | 'spread';

/**
 * Как повёрнут вид.
 *
 * Это угол, под которым страницы лежат **на экране**. Файл от этого не
 * меняется: поворот живёт в состоянии просмотра и уходит вместе с окном.
 */
export type ViewRotation = 0 | 90 | 180 | 270;

/**
 * Что делает мышь на странице.
 *
 * Отдельного режима «заметка» здесь нет: текст на лист ставится одним
 * способом — рамкой редактора (`editorOnPage.action = 'block'`). Два
 * механизма для одного и того же («заметка» указателем и «рамка» редактором)
 * расходились во всём: и по геометрии, и по тому, что попадало в файл, и по
 * тому, как выглядит подсказка над листом. Один механизм — один результат.
 */
export type PointerTool =
  | 'hand'
  | 'select'
  | 'snapshot'
  | 'highlight'
  | 'pen'
  | 'eraser'
  | 'redact'
  /** Протянуть рамку — поставить прямоугольник с контуром и заливкой. */
  | 'rect'
  /** Протянуть рамку — вписать в неё круг (эллипс). */
  | 'ellipse'
  /** Примечание: протянуть рамку или щёлкнуть — под местом появится поле комментария. */
  | 'note'
  /** Протянуть рамку — и поставить в ней гиперссылку. */
  | 'link'
  /** Рамка поиска QR-кодов: в ней коды ищутся и накладываются ссылками. */
  | 'qr'
  /** Редактор PDF: что именно делает мышь, решает `editorOnPage.action`. */
  | 'edit';

export type SidebarMode = 'thumbnails' | 'outline' | null;

/**
 * Что редактор PDF (`editor/*` в ядре) делает мышью на листе.
 *
 * * `replace` — щелчок по строке открывает её для правки на месте, с
 *   панелью шрифта над ней; правая кнопка — меню строки;
 * * `block` — протянутая рамка становится полем ввода блока текста, который
 *   ляжет в содержимое страницы, а остаток — на новые листы;
 * * `image` — картинки страницы в рамках: правая кнопка — заменить,
 *   извлечь, удалить; протянутая по пустому месту рамка — вставить новую;
 * * `review` — протянутая рамка помечает область для правки и открывает
 *   поле комментария (по тексту то же делает выделение и Ctrl+Alt+M).
 *
 * Аннотаций `/FreeText` и `/Square` здесь больше нет: вместо них —
 * рецензирование, пометки с комментариями и отметкой «выполнено».
 */
export type EditorAction = 'replace' | 'block' | 'image' | 'review';

/**
 * Новое примечание: пометка уже выбрана, ждёт текста комментария.
 *
 * Начинают его в двух местах — меню выделения в просмотрщике и рамка в
 * режиме рецензирования, — а поле ввода рисует слой примечаний: общего
 * родителя у них нет, поэтому черновик живёт здесь.
 */
export interface ReviewDraft {
  page: number;
  kind: 'text' | 'area';
  /** Рамки в пунктах от левого верхнего угла страницы. */
  rects: { left: number; top: number; width: number; height: number }[];
  /** Выделенный текст — показать в поле, к чему примечание. */
  quote?: string;
}

/** Рамка, протянутая на листе для редактора: пункты от левого верхнего угла. */
export interface EditorDraft {
  page: number;
  rect: { left: number; top: number; width: number; height: number };
}

/**
 * Редактор на листе: режим мыши и протянутая рамка.
 *
 * Живёт в состоянии просмотра по той же причине, что и рамка обрезки: режим
 * выбирают в панели, а рамку тянут в просмотрщике, и общего родителя у них нет.
 */
export interface EditorOnPage {
  action: EditorAction;
  draft: EditorDraft | null;
  options: EditorOptions;
}

/**
 * Настройки редактора, которых нет в панели форматирования.
 *
 * Шрифт, кегль и цвета текста берутся из той же панели, что у заметок
 * (`markupStyle`): панель одна на всё, что набирают на листе.
 */
export interface EditorOptions {
  /** Не влезший текст «машинки»: на новые листы или вернуть остатком. */
  overflow: 'new-pages' | 'clip';
  /**
   * Как набирают новый текст: в рамке, где строки переносятся по её ширине,
   * или «пишущей машинкой» — щелчок в любом месте, строки только по Enter,
   * поле растёт под текст. Так называют этот инструмент Acrobat и Foxit.
   */
  blockStyle: 'frame' | 'typewriter';
  /**
   * Что выделяет «Правка текста»: абзац целиком или одну физическую строку.
   * Alt держит «Строку» временно, а переключатель у чипа — постоянно.
   */
  selection: 'paragraph' | 'line';
}

export const DEFAULT_EDITOR_OPTIONS: EditorOptions = {
  overflow: 'new-pages',
  blockStyle: 'frame',
  selection: 'paragraph',
};

/** Инструменты разметки — им нужен слой поверх страницы. */
export const MARKUP_TOOLS: PointerTool[] = ['highlight', 'pen', 'eraser', 'redact', 'rect', 'ellipse'];

export const MIN_ZOOM = 0.1;

/**
 * Предел увеличения.
 *
 * Восьмикратный рассчитан на страницу форматом с лист: A4 при 800 % и так шире
 * любого монитора. Но документ из обрезанных сканов состоит из страниц по
 * 120 мм и меньше, а обрезок в 50 мм при том же пределе едва перерастает окно —
 * разглядеть на нём подпись или мелкую цифру нечем.
 *
 * Растеризация от предела не страдает: `dpiFor` всё равно упирается в 300 dpi,
 * а дальше масштаб применяется к готовой картинке средствами CSS.
 */
export const MAX_ZOOM = 20;

/**
 * Цвет и толщина, которыми рисуют прямо сейчас.
 *
 * Живут в состоянии просмотра, а не в списке разметки: это настройка
 * инструмента, а не свойство уже нарисованного. Менять цвет готового штриха
 * пользователь не просит, а вот выбрать цвет перед рисованием — просит всегда.
 */
export interface MarkupStyle {
  /** Цвет маркера. */
  highlight: string;
  /**
   * Как ведёт себя маркер.
   *
   * `area` — красит протянутую область как есть: единственный рабочий вариант
   * на скане, где текстового слоя нет вовсе. `text` — прилипает к тексту под
   * курсором, как в обычном просмотрщике: подсвечиваются ровно строки и ровно
   * те слова, по которым провели.
   */
  highlightMode: HighlightMode;
  /**
   * Как ставят ссылку.
   *
   * `area` — протянутой рамкой, как раньше: единственный рабочий вариант на
   * скане, где текстового слоя нет вовсе. `text` — по выделенному тексту:
   * рамки ложатся на строки выделения, и ссылка ставится на фразу, а не на
   * место, которое человек угадал.
   */
  linkMode: LinkMode;
  /** Цвет карандаша. */
  ink: string;
  /** Толщина карандаша в пунктах. */
  inkWidth: number;
  /** Цвет контура фигуры. */
  shapeStroke: string;
  /** Цвет заливки фигуры; `NO_FILL` — прозрачная. */
  shapeFill: string;
  /** Толщина контура фигуры в пунктах. */
  shapeWidth: number;
  /** Цвет букв заметки. */
  noteText: string;
  /** Цвет подложки заметки. */
  noteBackground: string;
  /** Гарнитура заметки. Жирность и наклон — отдельными признаками. */
  noteFont: NoteFont;
  noteBold: boolean;
  noteItalic: boolean;
  /** Выравнивание строк внутри рамки. */
  noteAlign: TextAlign;
  /** Межстрочный интервал долями кегля. */
  noteLineHeight: number;
  /** Кегль заметки в пунктах. */
  noteSize: number;
}

export type TextAlign = 'left' | 'center' | 'right';

export type HighlightMode = 'area' | 'text';

export type LinkMode = 'area' | 'text';

/** Значение цвета, означающее «не заливать». Его понимает и ядро. */
export const NO_FILL = 'transparent';

/**
 * Чем закрасить кружок палитры.
 *
 * «Нет подложки» пустым кружком не показать — он читается как белый цвет.
 * Косая штриховка — привычная условность «прозрачно».
 */
export function swatchBackground(color: string): string {
  return isTransparent(color)
    ? 'repeating-linear-gradient(45deg, #a1a1aa 0 3px, #3f3f46 3px 6px)'
    : color;
}

/** Прозрачна ли заливка. Пустая строка — тоже «нет». */
export function isTransparent(color: string | undefined): boolean {
  const value = color?.trim().toLowerCase();
  return value === undefined || value === '' || value === NO_FILL || value === 'none';
}

/**
 * Гарнитура заметки: обобщённая (`sans`, `serif`, `mono`) или имя
 * установленного шрифта — `Times New Roman`, `Calibri`.
 *
 * Жирность и наклон вынесены в отдельные переключатели: так их ставят во
 * всех редакторах, и так их можно сочетать, не превращая список гарнитур в
 * список начертаний. Имя для ядра собирает `fontName` из `app/fonts`.
 */
export type NoteFont = string;

/** Межстрочные интервалы: те же, что предлагают текстовые редакторы. */
export const NOTE_LINE_HEIGHTS = [1, 1.15, 1.25, 1.5, 2] as const;

/** Имя начертания для ядра: гарнитура плюс признаки. */
export function noteFontName(style: {
  noteFont: NoteFont;
  noteBold: boolean;
  noteItalic: boolean;
}): string {
  return fontName(style.noteFont, style.noteBold, style.noteItalic);
}

/** Экранная гарнитура по имени, которое ушло бы в ядро. */
export const noteFontCss = fontCss;

/** Кегли заметки: те же, что предлагают текстовые редакторы. */
export const NOTE_SIZES = [8, 9, 10, 11, 12, 14, 16, 20, 24] as const;

/** Палитра для текста и подложек заметок: тёмные и светлые вперемежку. */
export const NOTE_COLORS = [
  '#111827',
  '#b91c1c',
  '#1d4ed8',
  '#15803d',
  '#a16207',
  '#ffffff',
] as const;

/**
 * Подложки заметок. `transparent` — её отсутствие.
 *
 * Заметка без подложки нужна, когда текст пишут поверх свободного места или
 * поверх картинки: цветной прямоугольник там только мешает. Ядро понимает это
 * же слово и просто не рисует прямоугольник.
 */
export const NOTE_BACKGROUNDS = [
  NO_FILL,
  '#fef08a',
  '#bbf7d0',
  '#bfdbfe',
  '#fed7aa',
  '#ffffff',
] as const;

/**
 * Палитра маркера: полупрозрачные заливки, сквозь которые виден текст.
 *
 * Жёлтого здесь нет: он закреплён за примечаниями (см. `editor/review.rs`),
 * иначе подсветка правки и подсветка комментария выглядели бы одинаково, а
 * это ровно то, что человек должен различать с первого взгляда. Первым идёт
 * голубой: на нём правка заметнее жёлтого комментария.
 */
export const HIGHLIGHT_COLORS = [
  '#4ad3ff',
  '#8bf34a',
  '#ff8ad8',
  '#ff7a45',
  '#c084fc',
] as const;

/** Палитра карандаша: насыщенные — хорошо видны на белой бумаге. */
export const INK_COLORS = [
  '#e11d48',
  '#2563eb',
  '#16a34a',
  '#f59e0b',
  '#0f172a',
  '#7c3aed',
] as const;

/** Толщина карандаша в пунктах. */
export const INK_WIDTHS = [1, 2, 4, 8] as const;

const DEFAULT_MARKUP_STYLE: MarkupStyle = {
  highlight: HIGHLIGHT_COLORS[0],
  // По умолчанию маркер прилипает к тексту: так ведут себя все просмотрщики, и
  // именно этого ждёт человек, который выделяет фразу. Свободную область
  // включают осознанно — для сканов и картинок.
  highlightMode: 'text',
  // Ссылку по умолчанию ставят по выделенному тексту: ссылка на фразу — то,
  // ради чего её и ставят, а рамку тянут осознанно — на скане или на картинке.
  linkMode: 'text',
  ink: INK_COLORS[0],
  inkWidth: 2,
  // Фигуры по умолчанию обводят красным и не заливают: заливка чаще нужна
  // там, где место на листе отмечают сплошным пятном, и её выбирают осознанно.
  shapeStroke: INK_COLORS[0],
  shapeFill: NO_FILL,
  shapeWidth: 2,
  noteText: NOTE_COLORS[0],
  // По умолчанию подложки нет: текст на странице чаще пишут поверх свободного
  // места, и жёлтый прямоугольник там оказывается лишним.
  noteBackground: NO_FILL,
  noteFont: 'sans',
  noteBold: false,
  noteItalic: false,
  noteAlign: 'left',
  noteLineHeight: 1.25,
  noteSize: 11,
};

/**
 * Рамка обрезки, которую тянут прямо на странице.
 *
 * Живёт в состоянии просмотра, а не в панели инструмента: её рисует
 * просмотрщик, а цифры показывает панель, и общего родителя у них нет.
 * Координаты — пункты от левого верхнего угла видимой страницы, как везде в
 * интерфейсе.
 */
export interface CropDraft {
  page: number;
  left: number;
  top: number;
  width: number;
  height: number;
}

/**
 * Положение просмотра в документе: страница и точка на ней.
 *
 * Точка — в пунктах, а не в пикселях: масштаб меняется, и пиксельное
 * смещение после смены масштаба указывало бы совсем другое место.
 */
export interface ViewPosition {
  /** Страница, у которой стоит верх окна просмотра. */
  page: number;
  /** Смещение от верхнего края страницы, в пунктах. */
  offsetPt: number;
}

export interface ViewValue {
  zoom: number;
  /** Подгонка: пересчитывает масштаб при изменении размера окна. */
  fit: 'width' | 'page' | 'none';
  /** Масштаб подогнан под ширину колонки, а не под страницу. */
  columnFit: boolean;
  layout: PageLayout;
  tool: PointerTool;
  sidebar: SidebarMode;
  /** Страница, которая сейчас в поле зрения. */
  page: number;
  /** Запрос поиска по документу. */
  search: string;
  /**
   * Найденные совпадения — рамки в пунктах от левого верхнего угла страницы.
   *
   * Пустой список означает «поиск не дал результата», а не «поиск не шёл»:
   * пока запрос меняется, старые совпадения снимаются, иначе подсветка
   * мигала бы на месте прежних находок.
   */
  searchHits: SearchHit[];
  /**
   * Номер текущего совпадения — то, на которое человек смотрит сейчас.
   *
   * Оно подсвечено сильнее остальных и показывается счётчиком «3 / 17».
   * `-1` — совпадение ещё не выбрано.
   */
  searchCursor: number;
  /**
   * Находки скрытия данных — рамки в пунктах от левого верхнего угла страницы.
   *
   * Живут в состоянии вида, а не в панели: панель «Скрыть данные» их
   * находит, а просмотрщик показывает, где именно нашлось.
   */
  redactionHits: RedactionHit[];
  /**
   * Запрос на показ свойств документа: пункт контекстного меню на листе просит
   * открыть их, а левая панель превращает запрос в свою вкладку и снимает его.
   * Свойства живут в левой панели — отдельной колонки справа нет.
   */
  propertiesRequested: boolean;
  /** Чем рисуют прямо сейчас: цвет маркера, цвет и толщина карандаша. */
  markupStyle: MarkupStyle;
  /** Рамка обрезки поверх страницы. `null` — инструмент закрыт. */
  cropDraft: CropDraft | null;
  /** Редактор на листе. `null` — редактор выключен. */
  editorOnPage: EditorOnPage | null;
  /** Окно рецензирования открыто. */
  reviewOpen: boolean;
  /**
   * Рамка поиска QR-кодов.
   *
   * Коды ищутся там, где человек указал: рамку он рисует мышью по листу, и
   * потом может поправить её за края. `null` — рамки ещё нет (или режим
   * выключен).
   */
  qrDraft: CropDraft | null;
  /**
   * Коды, найденные в рамке.
   *
   * Рамки — в долях листа: так они не зависят от размера картинки на
   * экране. Живут здесь, а не в просмотрщике: кнопка «Сохранить ссылками»
   * стоит в ленте и должна знать, что найдено.
   */
  qrHits: QrCodeHit[];
  /**
   * Заполнение форм: поля `/AcroForm` поверх листа.
   *
   * Отдельный режим, а не инструмент указателя: мышь в нём по-прежнему
   * выделяет текст, а поля забирают нажатия сами.
   */
  formMode: boolean;
  /**
   * Полноэкранный режим чтения: окно отдаёт только документ.
   *
   * Прячет заголовок, ленту, боковые панели и строку состояния — всю
   * обвязку, в которой файлом работают. Остаётся читать.
   */
  readingMode: boolean;
  /**
   * Ночной режим: лист показывается тёмным.
   *
   * Тёмный лист получается инверсией: белый становится чёрным, а чёрный текст —
   * светлым. Фильтр ложится на сам лист, а не на окно: иначе тёмным станет
   * весь интерфейс, и читать будет нечем.
   */
  nightMode: boolean;
  /** Поворот вида: 0, 90, 180, 270. */
  viewRotation: ViewRotation;
  /** Ветка примечаний, выбранная в окне или на листе. */
  reviewFocus: string | null;
  /** Новое примечание, ждущее текста. */
  reviewDraft: ReviewDraft | null;
  /**
   * Страницы, отмеченные в панели эскизов, по возрастанию.
   *
   * Живут здесь, а не в документе: это указание «над чем работать сейчас»,
   * такое же по природе, как текущий инструмент. При смене документа
   * выделение сбрасывает сама панель.
   */
  selection: number[];

  setZoom: (zoom: number) => void;
  /** Масштаб, вычисленный подгонкой: режим подгонки при этом сохраняется. */
  setFittedZoom: (zoom: number) => void;
  zoomBy: (factor: number) => void;
  setFit: (fit: 'width' | 'page' | 'none') => void;
  setLayout: (layout: PageLayout) => void;
  setTool: (tool: PointerTool) => void;
  setSidebar: (mode: SidebarMode) => void;
  setPage: (page: number) => void;
  setSearch: (query: string) => void;
  /** Совпадения, найденные по текущему запросу. */
  setSearchHits: (hits: SearchHit[]) => void;
  /** Какой совпадение считать текущим. */
  setSearchCursor: (index: number) => void;
  /** Находки скрытия данных: что предпросмотр нашёл на листах. */
  setRedactionHits: (hits: RedactionHit[]) => void;
  /** Просит показать свойства (`true`) или снимает запрос (`false`). */
  setPropertiesRequested: (requested: boolean) => void;
  setMarkupStyle: (change: Partial<MarkupStyle>) => void;
  setCropDraft: (draft: CropDraft | null) => void;
  setEditorOnPage: (state: EditorOnPage | null) => void;
  /**
   * Включает режим редактора — или выключает, если он уже включён (кнопка
   * ленты нажимается и отжимается). `null` — выключить в любом случае.
   * С настройками режим считается тем же, только если совпадают и они:
   * «Новый текст» в рамке и «машинкой» — две разные кнопки.
   */
  toggleEditor: (action: EditorAction | null, options?: Partial<EditorOptions>) => void;
  setReviewOpen: (open: boolean) => void;
  /** Рамка поиска QR-кодов на странице. */
  setQrDraft: (draft: CropDraft | null) => void;
  /** Коды, найденные в рамке. */
  setQrHits: (hits: QrCodeHit[]) => void;
  /** Включить или выключить заполнение форм. */
  setFormMode: (on: boolean) => void;
  /** Включить или выключить полноэкранный режим чтения. */
  setReadingMode: (on: boolean) => void;
  /** Включить или выключить ночной режим. */
  setNightMode: (on: boolean) => void;
  /** Повернуть вид на четверть оборота влево или вправо. */
  rotateView: (step: 90 | -90) => void;
  setReviewFocus: (id: string | null) => void;
  setReviewDraft: (draft: ReviewDraft | null) => void;
  setSelection: (pages: number[]) => void;
  /**
   * Показать документ: сменился активный.
   *
   * Номер страницы и положение прокрутки — свойства **документа**, а не окна:
   * у новой книги своя нумерация и своя первая страница. Без этого новая книга
   * открывалась там, где кончилась предыдущая, а запрос прокрутки от прошлого
   * документа уезжал и на эту.
   *
   * И обратно: у документа есть своё место, и переключение между вкладками
   * возвращает к нему, а не к началу. Человек оставил книгу на сороковой
   * странице, перешёл к другой, вернулся — и снова видит ту же страницу.
   */
  setDocument: (id: string | null) => void;
  /**
   * Запомнить, где человек остановился в документе.
   *
   * Пишется в ссылку, а не в состояние: положение нужно только при возврате
   * к документу, и перерисовывать из-за него окно незачем.
   */
  rememberPosition: (id: string, position: ViewPosition) => void;
  /**
   * Забыть положение документа: его закрыли, возвращаться к нему некуда.
   */
  forgetPosition: (id: string) => void;
  /**
   * Просьба прокрутить просмотрщик к странице; счётчик меняется при каждом
   * вызове.
   *
   * Запрос помнит, какому документу он адресован: чужой запрос — это
   * прокрутка чужой книги, и применять его здесь нельзя.
   *
   * `offset` — точка на странице, к которой идёт прокрутка, в пунктах от её
   * верхнего края. Без него просмотрщик показывает верх страницы, а с ним —
   * само найденное место: искать взглядом среди строк не приходится.
   *
   * `exact` — вернуть документ на прежнее место: точка встаёт ровно в верхний
   * край окна, без поля сверху, и прокрутка идёт без анимации.
   */
  scrollRequest: {
    page: number;
    token: number;
    document: string | null;
    offset?: number;
    exact?: boolean;
  } | null;
  requestScroll: (page: number, offset?: number) => void;
  /**
   * Просьба подогнать масштаб под ширину колонки.
   *
   * Индекс — номер колонки на странице, `-1` — «та, что под курсором, а
   * если курсора нет, то ближайшая к середине экрана». Счётчик меняется при
   * каждом вызове: по нему просмотрщик понимает, что просьба новая, и не
   * повторяет старую при перерисовке.
   */
  columnRequest: { page: number; index: number; token: number } | null;
  requestColumnFit: (index?: number, page?: number) => void;
  /** Экранная точка последнего щипка — просмотрщик держит её на месте. */
  pinchPoint: { x: number; y: number } | null;
}

const ViewContext = createContext<ViewValue | null>(null);

export const clampZoom = (zoom: number) => Math.min(Math.max(zoom, MIN_ZOOM), MAX_ZOOM);

/** Во сколько раз меняет масштаб один щелчок колеса мыши с Ctrl. */
const WHEEL_STEP = 1.12;

/** Какую долю пути до цели масштаб проходит за кадр. */
const ZOOM_EASING = 0.3;

/**
 * Щелчок колеса мыши, а не щипок тачпада.
 *
 * Оба приходят событием `wheel` с `ctrlKey`, и различить их можно только по
 * дельте: щипок шлёт дробные единицы (27,15; 8,12; 0,85 — замер
 * с настоящего тачпада), колесо — целые десятки и сотни на щелчок. Мыши с
 * «бесступенчатым» колесом шлют мелкие дельты и честно попадают в щипок —
 * для них это и правильно: колесо у них и есть непрерывное.
 */
function isWheelNotch(event: WheelEvent): boolean {
  if (event.deltaMode !== 0) return true;
  return Number.isInteger(event.deltaY) && Math.abs(event.deltaY) >= 50;
}

/**
 * Счётчик запросов прокрутки.
 *
 * Каждый запрос получает номер на единицу больше предыдущего: по нему
 * просмотрщик понимает, что запрос новый, и повторять его не надо. Время
 * брать нельзя — два запроса в одну миллисекунду получили бы один номер.
 */
let scrollToken = 0;

/**
 * Счётчик просьб «подогнать под колонку».
 *
 * Отдельный от прокрутки: просьба одна и та же, а повторять её нельзя —
 * иначе просмотрщик заново прыгал бы к колонке при каждой перерисовке.
 */
let columnToken = 0;

export function ViewProvider({ children }: { children: ReactNode }) {
  // Как показывать документы по умолчанию — из настроек. Человек выбирает
  // это один раз, а не перед каждым открытием.
  const { viewer } = useSettings();
  const [zoom, setZoomState] = useState(1);
  const [fit, setFit] = useState<'width' | 'page' | 'none'>(viewer.defaultFit);
  // Масштаб подогнан под ширину колонки. Подгонка колонки — разовая, а режим
  // подгонки остаётся прежним, поэтому это отдельный признак: иначе кнопке
  // «По ширине колонки» нечем было бы себя показать включённой.
  const [columnFit, setColumnFit] = useState(false);
  const [layout, setLayout] = useState<PageLayout>(viewer.defaultLayout);
  const [tool, setTool] = useState<PointerTool>('select');
  // Заполнение форм живёт рядом с инструментом указателя, а не вместо него:
  // поля ложатся поверх листа и забирают нажатия себе, а всё остальное
  // (выделение текста, поиск) продолжает работать как обычно.
  const [formMode, setFormMode] = useState(false);
  // Полноэкранный режим чтения, ночной режим и поворот вида — то, про что
  // человек думает, читая, а не работая с файлом. Поэтому живут здесь, а не в
  // настройках: переключают их часто и под рукой, и хранить между запусками
  // незачем.
  const [readingMode, setReadingMode] = useState(false);
  const [nightMode, setNightMode] = useState(false);
  const [viewRotation, setViewRotation] = useState<ViewRotation>(0);
  const [sidebar, setSidebar] = useState<SidebarMode>(
    viewer.sidebarOnStart ? 'thumbnails' : null,
  );
  const [page, setPage] = useState(1);
  const [search, setSearch] = useState('');
  const [searchHits, setSearchHits] = useState<SearchHit[]>([]);
  // `-1` — совпадение ещё ни одно не показано: человек нашёл запрос, но ещё
  // не перешёл ни к одному из них.
  const [searchCursor, setSearchCursor] = useState(-1);
  const [redactionHits, setRedactionHits] = useState<RedactionHit[]>([]);
  // Не «открыто», а «запрошено»: свойства показывает левая панель, и она же
  // снимает запрос, когда открывает свою вкладку.
  const [propertiesRequested, setPropertiesRequested] = useState(false);
  const [scrollRequest, setScrollRequest] = useState<{
    page: number;
    token: number;
    document: string | null;
    offset?: number;
    exact?: boolean;
  } | null>(null);
  const [columnRequest, setColumnRequest] = useState<{
    page: number;
    index: number;
    token: number;
  } | null>(null);
  const [markupStyle, setMarkupStyleState] = useState<MarkupStyle>(DEFAULT_MARKUP_STYLE);
  const [cropDraft, setCropDraft] = useState<CropDraft | null>(null);
  const [editorOnPage, setEditorOnPage] = useState<EditorOnPage | null>(null);
  const [reviewOpen, setReviewOpen] = useState(false);
  const [qrDraft, setQrDraft] = useState<CropDraft | null>(null);
  const [qrHits, setQrHits] = useState<QrCodeHit[]>([]);
  const [reviewFocus, setReviewFocus] = useState<string | null>(null);
  const [reviewDraft, setReviewDraft] = useState<ReviewDraft | null>(null);
  // Настройки редактора переживают смену режима: «Если не помещается»
  // выбирают один раз, а не при каждом входе в «Новый текст».
  const editorOptions = useRef<EditorOptions>(DEFAULT_EDITOR_OPTIONS);
  if (editorOnPage) editorOptions.current = editorOnPage.options;

  // Активный документ — тот, чьи страницы сейчас смотрят.
  //
  // Держим его в ссылке, а не в состоянии: он нужен только для того, чтобы
  // пометить запрос прокрутки именем документа, а перерисовывать из-за него
  // окно незачем.
  const documentId = useRef<string | null>(null);

  // Документы, которые уже показали: по ним решаем, применять ли умолчания.
  const opened = useRef(new Set<string>());

  // Положение просмотра в каждом документе: у вкладки своя страница и своя
  // точка на ней.
  //
  // Помнит просмотр, а не хранилище: положение — это то, как человек смотрит
  // на документ, а не свойство документа. И держится оно в ссылке: писать
  // его на каждой прокрутке в состояние означало бы перерисовывать ленту
  // заново.
  const positions = useRef(new Map<string, ViewPosition>());

  // Умолчания просмотра — на последние значения. Читать их надо в момент
  // открытия документа, а не в момент создания провайдера: человек мог
  // поменять настройку, уже открыв что-то.
  const viewerRef = useRef(viewer);
  viewerRef.current = viewer;

  // Режим читается из ссылки: функция-обновитель состояния должна остаться
  // чистой, а переключить заодно и указатель — побочное действие.
  const editorNow = useRef(editorOnPage);
  editorNow.current = editorOnPage;

  const toggleEditor = useCallback((action: EditorAction | null, options?: Partial<EditorOptions>) => {
    const current = editorNow.current;
    const same =
      current?.action === action &&
      Object.entries(options ?? {}).every(([key, value]) => current.options[key as keyof EditorOptions] === value);
    if (action === null || same) {
      setEditorOnPage(null);
      setTool('select');
      return;
    }
    setEditorOnPage({ action, draft: null, options: { ...editorOptions.current, ...options } });
    setTool('edit');
  }, []);

  /**
   * Повернуть вид на четверть оборота.
   *
   * Угол всегда круглый: четверть оборота — это понятный поворот, который
   * человек отменит тем же нажатием в другую сторону, а «чуть-чуть наклон»
   * испортил бы и текст, и рамки.
   */
  const rotateView = useCallback((step: 90 | -90) => {
    setViewRotation((current) => ((((current + step) % 360) + 360) % 360) as ViewRotation);
  }, []);

  const [selection, setSelectionState] = useState<number[]>([]);

  const setMarkupStyle = useCallback((change: Partial<MarkupStyle>) => {
    setMarkupStyleState((current) => ({ ...current, ...change }));
  }, []);

  // Порядок и уникальность держим здесь, а не у вызывающих: страницы попадают
  // в выделение и по одной, и диапазоном, и все сразу — сортировать в каждом
  // из этих мест значит рано или поздно где-то забыть.
  const setSelection = useCallback((pages: number[]) => {
    setSelectionState([...new Set(pages)].sort((a, b) => a - b));
  }, []);

  // ---------------------------------------------------------------------
  // Плавный масштаб
  // ---------------------------------------------------------------------
  //
  // Колесо мыши — это щелчки, а не жест: Chromium присылает на каждый щелчок
  // `deltaY` в сотню точек. Прежняя формула `exp(-delta · 0,01)` писалась под
  // щипок тачпада, у которого дельты — единицы, и на колесе превращала один
  // щелчок в скачок масштаба в e раз (со 100 % сразу на 272 %). Выглядело это
  // не как зум, а как смена картинки.
  //
  // Поэтому у колеса и кнопок своя дорога: щелчок меняет **цель** на одну
  // ступень, а масштаб догоняет её за несколько кадров. Несколько быстрых
  // щелчков складываются в одну цель — масштаб не дёргается на каждом, а
  // плывёт. Щипок идёт напрямую: он и так приходит десятками мелких событий,
  // и анимация поверх него давала бы запаздывание под пальцами.
  const zoomNow = useRef(zoom);
  zoomNow.current = zoom;
  const zoomGoal = useRef<number | null>(null);
  const zoomFrame = useRef<number | null>(null);
  /** Экранная точка последнего жеста — просмотрщик держит её на месте. */
  const pinchPoint = useRef<{ x: number; y: number } | null>(null);

  const stopZoomAnimation = useCallback(() => {
    if (zoomFrame.current !== null) cancelAnimationFrame(zoomFrame.current);
    zoomFrame.current = null;
    zoomGoal.current = null;
  }, []);

  const animateZoom = useCallback((goal: number) => {
    zoomGoal.current = clampZoom(goal);
    if (zoomFrame.current !== null) return;
    const step = () => {
      const target = zoomGoal.current;
      if (target === null) {
        zoomFrame.current = null;
        return;
      }
      const from = zoomNow.current;
      // Шаг в логарифмах: 100 → 120 % и 400 → 480 % проходят за одно время
      // и выглядят одинаково.
      const next = from * Math.pow(target / from, ZOOM_EASING);
      const arrived = Math.abs(Math.log(target / next)) < 0.004;
      const value = arrived ? target : next;
      zoomNow.current = value;
      setZoomState(value);
      if (arrived) {
        zoomFrame.current = null;
        zoomGoal.current = null;
      } else {
        zoomFrame.current = requestAnimationFrame(step);
      }
    };
    zoomFrame.current = requestAnimationFrame(step);
  }, []);

  useEffect(() => stopZoomAnimation, [stopZoomAnimation]);

  // Любое ручное изменение масштаба отменяет подгонку: иначе следующее
  // изменение размера окна вернуло бы масштаб обратно и это выглядело бы
  // как самопроизвольный откат.
  const setZoom = useCallback(
    (next: number) => {
      stopZoomAnimation();
      pinchPoint.current = null;
      setZoomState(clampZoom(next));
      setFit('none');
      setColumnFit(false);
    },
    [stopZoomAnimation],
  );

  // Кнопки «+/−» и Ctrl + «+/−» — те же щелчки, что у колеса, и так же плывут.
  // Точка щипка сбрасывается: без неё просмотрщик держит центр видимой
  // области, а не место, где когда-то щипали.
  const zoomBy = useCallback(
    (factor: number) => {
      pinchPoint.current = null;
      animateZoom((zoomGoal.current ?? zoomNow.current) * factor);
      setFit('none');
      setColumnFit(false);
    },
    [animateZoom],
  );

  // Подгонка сама выставляет масштаб — и не должна сама себя отменять.
  /**
   * Масштаб, вычисленный подгонкой под окно.
   *
   * Отличается от [`setZoom`] порогом, и порог здесь не косметический — он
   * разрывает петлю обратной связи.
   *
   * Подгонка меняет масштаб → меняется высота содержимого → у прокручиваемой
   * области появляется или пропадает вертикальная полоса → её `clientWidth`
   * отличается на ширину этой полосы → `ResizeObserver` зовёт подгонку снова.
   * Каждый круг отнимал у доступной ширины десяток точек, и масштаб полз вниз
   * сам по себе — заметнее всего после вставки отсканированных страниц, когда
   * лента резко вырастает и полоса появляется впервые.
   *
   * Полпроцента — меньше, чем человек различает на глаз, и заведомо больше
   * колебания от полосы прокрутки, с которого петля начиналась.
   */
  const setFittedZoom = useCallback((next: number) => {
    const value = clampZoom(next);
    setZoomState((current) => (Math.abs(value - current) / current < 0.005 ? current : value));
  }, []);

  /**
   * Запомнить, где человек остановился в документе.
   *
   * Вызывается на каждой прокрутке: положение должно быть готово к моменту,
   * когда человек переключится на другую вкладку и вернётся.
   */
  const rememberPosition = useCallback((id: string, position: ViewPosition) => {
    positions.current.set(id, position);
  }, []);

  /**
   * Забыть положение закрытого документа.
   *
   * Документ ушёл, и память под него — лишняя: вкладку с тем же id больше
   * не будет.
   */
  const forgetPosition = useCallback((id: string) => {
    positions.current.delete(id);
  }, []);

  /**
   * Показать документ: активный сменился.
   *
   * Страница и прокрутка — свойства документа, а не окна. Новая книга
   * открывается с первой страницы, а не с той, на которой кончилась
   * предыдущая: иначе человек попадал в середину чужой книги, а в режиме
   * «одна страница» — ещё и видел не тот лист.
   *
   * И обратно: у документа своё место, и возврат к нему это место восстанавливает.
   * Переключение между вкладками возвращало к началу — а человек оставил
   * книгу на сороковой странице и ждёт возвращения именно туда.
   *
   * Заодно гасится старый запрос прокрутки: он адресован прошлому документу,
   * и просмотрщик не должен применять его к новому.
   *
   * Умолчания из настроек применяются к документу **впервые**: открытый
   * документ показывается так, как человек настроил. Переключение между
   * уже открытыми вкладками их не трогает — иначе возврат к прежнему
   * документу терял бы и масштаб, и разбивку на листы.
   */
  const setDocument = useCallback(
    (id: string | null) => {
      documentId.current = id;
      // Прежнее место документа, если оно есть. Точка — в пунктах, поэтому
      // масштаб может быть любым: положение пересчитается под него.
      const saved = id ? positions.current.get(id) : undefined;
      if (saved) {
        setPage(saved.page);
        setScrollRequest({
          page: saved.page,
          offset: saved.offsetPt,
          exact: true,
          token: ++scrollToken,
          document: id,
        });
      } else {
        setPage(1);
        setScrollRequest({ page: 1, token: ++scrollToken, document: id });
      }
      if (id && !opened.current.has(id)) {
        opened.current.add(id);
        setFit(viewerRef.current.defaultFit);
        setColumnFit(false);
        setLayout(viewerRef.current.defaultLayout);
      }
    },
    [],
  );

  /**
   * Просьба прокрутить к странице или к месту на ней.
   *
   * `offset` — точка на странице в пунктах от её верхнего края. Её знает
   * поиск: найденное место — это конкретная строка, а не «страница целиком».
   */
  const requestScroll = useCallback((target: number, offset?: number) => {
    // Запрос помнит документ: чужой прокручивать нельзя.
    setScrollRequest({
      page: target,
      token: ++scrollToken,
      document: documentId.current,
      offset,
    });
    setPage(target);
  }, []);

  /**
   * Подогнать масштаб под ширину колонки.
   *
   * Индекс — номер колонки на странице, `-1` — «та, что ближе к середине
   * окна». Страницу можно задать явно: подгонка идёт по колонкам **той**
   * страницы, под которой стоит курсор, а не той, что случайно оказалась
   * текущей в строке состояния.
   */
  const requestColumnFit = useCallback(
    (index = -1, target?: number) => {
      setColumnRequest({ page: target ?? page, index, token: ++columnToken });
      setColumnFit(true);
    },
    [page],
  );

  // ---------------------------------------------------------------------
  // Щипок на тачпаде
  // ---------------------------------------------------------------------
  //
  // Слушатель висит на окне, а не на области страниц, и на то две причины.
  // Во-первых, гасить системный зум нужно **везде**: щипок над лентой или над
  // панелью эскизов иначе отмасштабирует всё окно вместе с интерфейсом.
  // Во-вторых, область страниц существует только когда документ открыт, а
  // жест пользователь пробует и на пустом экране.
  //
  // Слушатель ставится вручную с `passive: false`. React с 17-й версии вешает
  // `wheel` пассивно, и `preventDefault` внутри `onWheel` молча игнорируется —
  // ровно та грабля, из-за которой перехват щипка обычно и не работает.
  useEffect(() => {
    const onWheel = (event: WheelEvent) => {
      // Панорамирование двумя пальцами отдаём обычной прокрутке: так плавнее
      // всего, и инерция драйвера остаётся живой.
      if (!event.ctrlKey) return;
      event.preventDefault();

      // Открыто окно — масштаб документа за ним не трогаем. Если у окна есть
      // своя настройка масштаба, жест уходит ему и только ему; если нет —
      // гасится вовсе.
      if (modalOpen()) {
        topModal()?.zoom?.(event);
        return;
      }

      // `deltaMode: 1` — это строки, а не пиксели (так шлёт Firefox).
      const delta = event.deltaMode === 1 ? event.deltaY * 16 : event.deltaY;
      if (delta === 0) return;

      pinchPoint.current = { x: event.clientX, y: event.clientY };
      setFit('none');
      setColumnFit(false);

      if (isWheelNotch(event)) {
        // Щелчок колеса: ступень к цели, дальше масштаб доплывает сам.
        // Быстрая прокрутка присылает несколько щелчков в одном событии —
        // их число и берём, но не больше четырёх, чтобы не улететь.
        const notches = Math.max(-4, Math.min(4, delta / 100));
        animateZoom((zoomGoal.current ?? zoomNow.current) * Math.pow(WHEEL_STEP, -notches));
        return;
      }

      // Щипок: сразу, без анимации. Экспонента вместо линейного шага — щипок
      // ощущается одинаково и на мелком, и на крупном масштабе.
      stopZoomAnimation();
      setZoomState((current) => clampZoom(current * Math.exp(-delta * 0.01)));
    };

    window.addEventListener('wheel', onWheel, { passive: false, capture: true });
    return () => window.removeEventListener('wheel', onWheel, { capture: true });
  }, [animateZoom, stopZoomAnimation]);

  const value = useMemo<ViewValue>(
    () => ({
      zoom,
      fit,
      columnFit,
      layout,
      tool,
      sidebar,
      page,
      search,
      searchHits,
      searchCursor,
      redactionHits,
      propertiesRequested,
      markupStyle,
      cropDraft,
      editorOnPage,
      reviewOpen,
      reviewFocus,
      reviewDraft,
      qrDraft,
      qrHits,
      formMode,
      readingMode,
      nightMode,
      viewRotation,
      selection,
      setZoom,
      setFittedZoom,
      zoomBy,
      setFit: (next) => setFit(next),
      setLayout,
      setTool,
      setSidebar,
      setPage,
      setSearch,
      setSearchHits,
      setSearchCursor,
      setRedactionHits,
      setPropertiesRequested,
      setMarkupStyle,
      setCropDraft,
      setEditorOnPage,
      toggleEditor,
      setReviewOpen,
      setReviewFocus,
      setReviewDraft,
      setQrDraft,
      setQrHits,
      setFormMode,
      setReadingMode,
      setNightMode,
      rotateView,
      setSelection,
      setDocument,
      rememberPosition,
      forgetPosition,
      scrollRequest,
      requestScroll,
      columnRequest,
      requestColumnFit,
      pinchPoint: pinchPoint.current,
    }),
    [
      zoom,
      fit,
      columnFit,
      layout,
      tool,
      sidebar,
      page,
      search,
      searchHits,
      searchCursor,
      redactionHits,
      propertiesRequested,
      markupStyle,
      cropDraft,
      editorOnPage,
      reviewOpen,
      reviewFocus,
      reviewDraft,
      qrDraft,
      qrHits,
      formMode,
      readingMode,
      nightMode,
      viewRotation,
      selection,
      setZoom,
      setFittedZoom,
      zoomBy,
      toggleEditor,
      rotateView,
      setMarkupStyle,
      setSelection,
      setDocument,
      rememberPosition,
      forgetPosition,
      scrollRequest,
      requestScroll,
      columnRequest,
      requestColumnFit,
    ],
  );

  return <ViewContext.Provider value={value}>{children}</ViewContext.Provider>;
}

export function useView(): ViewValue {
  const value = useContext(ViewContext);
  if (!value) {
    throw new Error('useView используется вне ViewProvider');
  }
  return value;
}
