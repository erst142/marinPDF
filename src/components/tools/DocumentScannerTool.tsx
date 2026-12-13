/**
 * Сканирование: снимки с камеры и планшетные сканеры превращаются в опрятный
 * документ.
 *
 * Экран собран вокруг одной мысли: автоматика предлагает, человек утверждает.
 * Границы листа находятся сами, но их видно и можно поправить, ухватив угол
 * мышью; фильтр применяется мгновенно к предпросмотру, чтобы выбор был
 * осознанным, а не наугад.
 *
 * ## Чего здесь больше нет
 *
 * Переключателя «Снимок и границы / Что получится». Он делил один экран на два
 * режима, и в каждом было видно ровно половину нужного: правя углы, человек не
 * видел результата, а глядя на результат, не мог поправить углы. Теперь режим
 * один — снимок с рамкой, — а обработанный вид показывает миниатюра в ленте
 * слева: она обновляется при смене фильтра, и оба состояния видны сразу.
 *
 * ## Окно, а не шторка
 *
 * Сканер — единственный инструмент, который открывается во весь экран. Дело не
 * в размашистости: у него три колонки, и в шторку шириной 26rem они не
 * помещаются никак. А кадрирование по четырём углам плохо живёт в узкой
 * полосе — чем мельче снимок, тем грубее ставятся углы, и тем хуже
 * выпрямление. Печать и выбор сканера по той же причине давно живут в
 * собственных окнах.
 *
 * ## Раскладка
 *
 * Слева панель настроек, справа лист — как в родных приложениях сканеров.
 * Порядок сверху вниз в левой панели повторяет порядок работы: откуда взять,
 * каким цветом, с каким разрешением, во что сохранить, — а внизу одна крупная
 * кнопка, которая это и делает.
 *
 * Настройки сеанса (автозахват, автовращение, выравнивание строк, шаблон
 * имени) убраны под значок в заголовке панели. Их задают один раз и забывают;
 * лёжа в общем списке рядом с цветом и разрешением, они отвлекали от того,
 * что меняют на каждом листе.
 *
 * Действия над листом — под кадром, с подписями: границы, весь кадр, поворот,
 * автоповорот, отмена, повтор, удаление. Раньше это был ряд значков над кадром:
 * их не замечали, а по значку без подписи не догадаться, что он делает. Под
 * ними — строка состояния: номер листа, точки переключения, увеличение.
 * Крестик закрытия — в правом верхнем углу окна, а не в шапке левой панели.
 *
 * Лента миниатюр — наша добавка, в образце её нет. Она видна с первого же
 * листа и не пропадает: держать в голове порядок десятка снимков нельзя, а
 * «1 из 8» на это не отвечает. Раньше она появлялась только со второго
 * листа — и после удаления до одного пропадала вместе с выбранным листом:
 * со стороны это выглядело так, будто удалилось всё.
 *
 * ## Фильтр виден и на миниатюре, и на кадре
 *
 * Миниатюра показывает готовый лист — с обрезкой, поворотом и фильтром. На
 * самом кадре фильтр показывает шторка «до / после»: слева от пунктирной
 * линии — с фильтром, справа — оригинал, линию двигают мышью. Шторка — только
 * для глаз: в документ лист уходит с фильтром целиком.
 *
 * Кнопки «Применить» здесь нет намеренно. Правки применяются сразу — подвинул
 * угол, и предпросмотр пересчитался, — поэтому фиксировать нечего, а кнопка,
 * которая ничего не делает, заставляла бы её искать. От того же ритуала уже
 * отказались в разметке страницы.
 *
 * ## Фильтр задаётся в одном месте
 *
 * Их было двое: набор кнопок для текущего листа и выпадающий список «для новых
 * страниц» в параметрах сеанса. Два элемента для одной величины — верный
 * способ развести их показания: человек менял один, смотрел на другой и не
 * понимал, почему лист выглядит не так. Остались радиокнопки «Цветового
 * режима»: они действуют на выбранный лист и запоминаются для тех, что
 * добавят следом.
 *
 * ## Что делать с листами — выбирают до нажатия
 *
 * Раньше выбор жил в кнопке с раскрывающимся списком: PDF на виду, изображения
 * и вставка под стрелкой. Но разница между ними не в употребимости, а в
 * результате, и узнать о ней, не открыв список, было нельзя. Теперь способ
 * стоит в «Сохранить как», а подпись на кнопке меняется вместе с ним — кнопка
 * не должна обещать PDF, когда выбраны изображения.
 *
 * ## Итог показывают до сохранения
 *
 * Кнопка выдачи больше не уводит сразу в диалог сохранения: сначала в этом же
 * окне открывается экран готовых листов — с обрезкой, поворотом и фильтром, —
 * и только после подтверждения начинается сборка. Раньше человек узнавал, что
 * получилось, из готового файла, когда править уже поздно: забытый лист,
 * съеденный край или перепутанный поворот обнаруживались после сохранения.
 *
 * Короткий путь не пострадал: итог берётся из уже посчитанного предпросмотра
 * листа, а кнопка подтверждения сразу в фокусе — хватает Enter.
 *
 * ## Отмена
 *
 * История своя у каждого листа, а не общая на сеанс: «отменить» всегда
 * означает «вернуть то, что я сейчас вижу». В неё попадает только законченная
 * правка — перетаскивание угла идёт мимо, иначе одно нажатие сдвигало бы угол
 * на пиксель назад.
 *
 * ## Жесты
 *
 * Увеличение кадра — щипок или Ctrl с колесом, и только они. Обычная прокрутка
 * двумя пальцами не перехватывается: ею листается сама панель. Различить их
 * можно единственным признаком — щипок приходит как `wheel` с `ctrlKey`.
 */

import clsx from 'clsx';
import {
  AlertTriangle,
  Columns2,
  Crop,
  Eye,
  FileDown,
  FileInput,
  Images,
  Maximize2,
  Plus,
  Redo2,
  RotateCcw,
  RotateCw,
  Ruler,
  ScanLine,
  Search,
  Settings2,
  Trash2,
  Undo2,
  Wand2,
  X,
  ZoomIn,
  ZoomOut,
} from 'lucide-react';
import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type Dispatch,
  type MouseEvent as ReactMouseEvent,
  type PointerEvent as ReactPointerEvent,
  type SetStateAction,
} from 'react';

import type { MessageKey } from '../../lang/areas';
import { useLang } from '../../lang/react';
import { t as translate } from '../../lang/core';

import * as api from '../../api/client';
import type {
  FilteredFrame,
  OpOutcome,
  PageAnalysis,
  PagePreview,
  BoundaryResult,
  DetectMode,
  Quad,
  ScanFilter,
  ScanPage,
  ScanPaper,
  ScanPoint,
  ScanProcessOptions,
  ScannerSupport,
  SourceRef,
} from '../../api/types';
import { useStore } from '../../app/store';
import { useSettings, type ScanInsertPosition } from '../../app/settings';
import { useView } from '../../app/view';
import { ContextMenu, type MenuAction, type MenuPosition } from '../ContextMenu';
import { ScanDialog } from '../ScanDialog';
import {
  Badge,
  Button,
  Callout,
  Field,
  IconButton,
  Select,
  SplitButton,
  Spinner,
  Switch,
  TextInput,
  Tooltip,
  pages as pagesLabel,
  useEscape,
  useExit,
  useFocusTrap,
} from '../ui';
import { MissingToolNotice, OutcomeSummary, baseName, useOperation } from './common';

interface ToolProps {
  onClose: () => void;
}

/**
 * Что именно отменяется и повторяется.
 *
 * Только рецепт обработки — рамка, поворот, фильтр, выравнивание. Всё
 * остальное в странице либо неизменно (снимок, разбор), либо приходит из ядра
 * (предпросмотр) и восстановится само при первом же пересчёте.
 */
interface PageEdit {
  quad: Quad;
  filter: ScanFilter;
  rotation: number;
  deskew: boolean;
}

/** Страница в работе: рецепт обработки плюс всё, что нужно для показа. */
interface WorkingPage {
  id: string;
  source: string;
  analysis: PageAnalysis;
  quad: Quad;
  filter: ScanFilter;
  rotation: number;
  deskew: boolean;
  /**
   * История правок этого листа: прошлое и отменённое будущее.
   *
   * История своя у каждого листа, а не общая на сеанс. Так «отменить» всегда
   * означает «вернуть то, что я сейчас вижу», — а общая история отменяла бы
   * правку соседнего листа, до которого человек уже не смотрит.
   */
  past: PageEdit[];
  future: PageEdit[];
  preview?: PagePreview;
  previewing: boolean;
}

/**
 * Сколько шагов правки помнит лист.
 *
 * Каждый шаг — это четыре поля рецепта, байты копеечные; предел стоит не ради
 * памяти, а чтобы стек не рос бесконечно за долгий сеанс.
 */
const HISTORY_DEPTH = 50;

/** Снимает с листа то, что участвует в отмене. */
function snapshot(page: WorkingPage): PageEdit {
  return {
    quad: page.quad,
    filter: page.filter,
    rotation: page.rotation,
    deskew: page.deskew,
  };
}

/**
 * Ползунок одного параметра фильтра.
 *
 * Рядом с ползунком стоит само значение: «0,20» не говорит ничего, а
 * «жирнее или тоньше» — говорит. Пояснение под ползунком объясняет, что
 * параметр делает, — иначе половина ползунков выглядит как ручки, которые
 * крутят наугад.
 */
function FilterSlider({
  label,
  hint,
  value,
  min,
  max,
  step,
  format,
  onChange,
}: {
  label: string;
  hint: string;
  value: number;
  min: number;
  max: number;
  step: number;
  format: (value: number) => string;
  onChange: (value: number) => void;
}) {
  return (
    <div className="space-y-1">
      <div className="flex items-baseline justify-between gap-2">
        <span className="text-xs text-secondary">{label}</span>
        <span className="text-xs tabular-nums text-muted">{format(value)}</span>
      </div>
      <input
        type="range"
        min={min}
        max={max}
        step={step}
        value={value}
        aria-label={label}
        onChange={(event) => onChange(Number(event.target.value))}
        className="h-1 w-full cursor-pointer appearance-none rounded-full bg-panel accent-accent"
      />
      <p className="text-[11px] leading-snug text-muted">{hint}</p>
    </div>
  );
}

const FILTER_OPTIONS: { value: ScanFilter; label: MessageKey; hint: MessageKey }[] = [
  {
    value: 'auto',
    label: "dialogs.docScanner.filter.auto",
    hint: "dialogs.docScanner.filter.autoHint",
  },
  { value: 'original', label: "dialogs.docScanner.original", hint: "dialogs.docScanner.filter.originalHint" },
  {
    value: 'magic-color',
    label: "dialogs.docScanner.filter.colour",
    hint: "dialogs.docScanner.filter.colourHint",
  },
  {
    value: 'black-and-white',
    label: "dialogs.scan.colour.monochrome",
    hint: "dialogs.docScanner.filter.monochromeHint",
  },
  { value: 'grayscale', label: "dialogs.print.grayHint", hint: "dialogs.docScanner.filter.grayscaleHint" },
];

/** Куда вставлять отсканированное в открытый документ. */
type InsertPosition = ScanInsertPosition;

/** Что именно сохраняем: выбирается до подтверждения на экране итогов. */
type PendingSave = 'pdf' | 'images' | 'insert';

/**
 * Разрешение, в котором пиксели пересчитываются в размер листа.
 *
 * Настройкой не выведено: у снимка с телефона разрешения нет вовсе, а у скана
 * оно приходит от самого аппарата и подставляется сюда.
 */
const DEFAULT_DPI = 300;

/**
 * Форматы, к которым приводится готовый лист. Стороны — миллиметры, книжная
 * ориентация; значения совпадают с `scan::session::Paper` в ядре.
 */
const PAPERS: { value: ScanPaper; label: MessageKey; mm?: [number, number] }[] = [
  { value: 'auto', label: "dialogs.docScanner.paper.auto" },
  { value: 'a3', label: "dialogs.docScanner.paper.a3", mm: [297, 420] },
  { value: 'a4', label: "dialogs.docScanner.paper.a4", mm: [210, 297] },
  { value: 'a5', label: "dialogs.docScanner.paper.a5", mm: [148, 210] },
  { value: 'letter', label: "dialogs.docScanner.paper.letter", mm: [215.9, 279.4] },
  { value: 'legal', label: "dialogs.docScanner.paper.legal", mm: [215.9, 355.6] },
];

/**
 * Угадывает формат листа по снимку и разрешению, в котором он снят.
 *
 * Нужно после сканирования: аппарат отдаёт пиксели и dpi, а человеку в поле
 * формата полезнее увидеть «A4», чем гадать. Ориентация не важна — лист,
 * положенный на стекло боком, остаётся тем же A4, поэтому стороны перед
 * сравнением упорядочиваются.
 *
 * Допуск в 7 % берёт на себя и поля сканера, и обрезку края: меньший
 * отбраковывал бы настоящий A4, больший — путал A4 с Letter, у которых
 * короткая сторона различается на те же 3 %.
 */
/**
 * Размер рамки в пикселях оригинала — то, что станет листом.
 *
 * Считается так же, как `Quad::output_size` в ядре: ширина по длинной из двух
 * горизонтальных сторон, высота — из вертикальных. Иначе подпись обещала бы
 * одно, а в документе получалось другое.
 */
function croppedPixels(page: WorkingPage): { width: number; height: number } {
  const { topLeft, topRight, bottomRight, bottomLeft } = page.quad;
  const distance = (a: ScanPoint, b: ScanPoint) => Math.hypot(a.x - b.x, a.y - b.y);
  const width = Math.max(distance(topLeft, topRight), distance(bottomLeft, bottomRight));
  const height = Math.max(distance(topLeft, bottomLeft), distance(topRight, bottomRight));
  // Поворот на четверть меняет стороны местами.
  return page.rotation % 2 === 0 ? { width, height } : { width: height, height: width };
}

/** Физический размер листа словами, миллиметры. */
function sheetMillimetres(page: WorkingPage, dpi: number): string {
  const { width, height } = croppedPixels(page);
  const mm = (px: number) => Math.round((px / Math.max(dpi, 1)) * 25.4);
  return translate('dialogs.docScanner.sizeMm', { width: mm(width), height: mm(height) });
}

/**
 * Похож ли будущий лист на бумагу вообще.
 *
 * Меньше открытки или больше плаката — почти наверняка разрешение не то, в
 * котором снимали: физический размер тогда уезжает ровно во столько же раз.
 */
function looksOdd(page: WorkingPage, dpi: number): boolean {
  const { width, height } = croppedPixels(page);
  const mm = (px: number) => (px / Math.max(dpi, 1)) * 25.4;
  const short = Math.min(mm(width), mm(height));
  const long = Math.max(mm(width), mm(height));
  return short < 90 || long < 120 || long > 600;
}

function guessPaper(widthPx: number, heightPx: number, dpi: number): ScanPaper {
  if (dpi <= 0) return 'auto';
  const mm = (px: number) => (px / dpi) * 25.4;
  const short = Math.min(mm(widthPx), mm(heightPx));
  const long = Math.max(mm(widthPx), mm(heightPx));

  for (const paper of PAPERS) {
    if (!paper.mm) continue;
    const [sheetShort, sheetLong] = paper.mm;
    const fits = (value: number, target: number) => Math.abs(value - target) / target <= 0.07;
    if (fits(short, sheetShort) && fits(long, sheetLong)) return paper.value;
  }
  return 'auto';
}

let pageCounter = 0;

export function DocumentScannerTool({ onClose }: ToolProps) {
   const { t } = useLang();
  const { notify, openFiles, active, editInPlace } = useStore();
  // Номер открытой страницы нужен для вставки «после текущей»: брать его из
  // просмотрщика честнее, чем догадываться.
  const view = useView();
  // Параметры фильтра живут в настройках приложения, а не в панели: настройку
  // фильтра человек подбирает один раз и ждёт её и в следующем сеансе.
  const settings = useSettings();
  // Ключ параметров фильтра: по нему видно, что настройки поменялись, — по
  // самим полям это не прочитать, а пересчитывать предпросмотр надо именно
  // тогда.
  const filterParamsKey = `${settings.scan.paletteSize}|${settings.scan.valueThreshold}|${settings.scan.saturationThreshold}|${settings.scan.binarizationStrength}|${settings.scan.illumination}`;
  const exporting = useOperation<OpOutcome>();
  // Родитель убирает окно сам, поэтому закрытие отложено: сначала гаснет
  // карточка, и только потом окно исчезает.
  const { closing, requestExit } = useExit();
  const close = useCallback(() => requestExit(onClose), [requestExit, onClose]);
  // Окно держит фокус внутри себя. Escape на экране итогов возвращает к правке
  // (свой обработчик ниже), а на остальных — тот же путь, что щелчок мимо.
  const card = useRef<HTMLDivElement>(null);
  useFocusTrap(card);

  // Нативные диалоги забирают фокус у окна приложения — и окно драйвера
  // сканера тоже. Пока они открыты, потеря фокуса щелчком мимо не считается.
  // Счётчик, а не флаг: диалоги могут идти друг за другом, и второй не должен
  // снимать защиту первого.
  const nativeDialogs = useRef(0);
  /** Вызов, на время которого окно теряет фокус по делу. */
  async function withNativeDialog<T>(call: () => Promise<T>): Promise<T> {
    nativeDialogs.current += 1;
    try {
      return await call();
    } finally {
      nativeDialogs.current -= 1;
    }
  }

  const [scanner, setScanner] = useState<ScannerSupport | null>(null);
  const [scanOpen, setScanOpen] = useState(false);
  const [pages, setPages] = useState<WorkingPage[]>([]);
  const [activeId, setActiveId] = useState<string | null>(null);
  const [dragIndex, setDragIndex] = useState<number | null>(null);
  const [adding, setAdding] = useState(false);

  // Настройки сеанса — те, что задают один раз и забывают. Начальные
  // значения берутся из настроек приложения: человек подобрал их однажды,
  // и ждать их от сеанса к сеансу незачем.
  const [autoDetect, setAutoDetect] = useState(settings.scan.autoDetect);
  const [detectMode, setDetectMode] = useState<DetectMode>(settings.scan.detectMode);
  const [redetecting, setRedetecting] = useState(false);
  const [autoRotate, setAutoRotate] = useState(settings.scan.autoRotate);
  const [defaultFilter, setDefaultFilter] = useState<ScanFilter>(settings.scan.filter);
  const [nameTemplate, setNameTemplate] = useState(settings.scan.nameTemplate);

  // Настройки итогового документа.
  // Разрешение больше не спрашивается: у снимка с телефона его нет вовсе, а у
  // скана оно известно от самого аппарата. Триста точек — общепринятое
  // значение для документов, и трогать его руками незачем.
  const [dpi, setDpi] = useState(DEFAULT_DPI);
  const [paper, setPaper] = useState<ScanPaper>(settings.scan.paper);
  const [insertAt, setInsertAt] = useState<InsertPosition>(settings.scan.insertAt);
  const [settingsOpen, setSettingsOpen] = useState(false);

  /**
   * Параметры обработки для ядра.
   *
   * Фильтр приходит отдельно и только когда он нужен: у листа фильтр свой,
   * а в настройках лежат пороги — их и передаём.
   */
  const processOptions = useMemo(
    () =>
      (filter?: ScanFilter): ScanProcessOptions => ({
        ...(filter ? { filter } : {}),
        paletteSize: settings.scan.paletteSize,
        valueThreshold: settings.scan.valueThreshold,
        saturationThreshold: settings.scan.saturationThreshold,
        binarizationStrength: settings.scan.binarizationStrength,
        illumination: settings.scan.illumination,
        dewarp: settings.scan.dewarp,
      }),
    [settings.scan],
  );

  // Увеличение живёт здесь, а не в редакторе кадра: показывает его строка
  // состояния под кадром, а меняют — и она, и щипок внутри самого кадра.
  const [zoom, setZoom] = useState(1);
  const [pan, setPan] = useState({ x: 0, y: 0 });

  // Шторка «до / после»: где линия (доля ширины кадра) и показывать ли её.
  // Живут здесь, а не в редакторе кадра: переходя к соседнему листу, человек
  // сравнивает то же место.
  const [split, setSplit] = useState(0.5);
  const [compare, setCompare] = useState(true);
  const [filtered, setFiltered] = useState<FilteredFrame | null>(null);
  const [menu, setMenu] = useState<{ position: MenuPosition; actions: (MenuAction | 'separator')[] } | null>(null);
  // Способ выдачи, который человек ещё не подтвердил: `null` — экран итогов
  // закрыт и идёт обычная работа с листом.
  const [pending, setPending] = useState<PendingSave | null>(null);

  const activePage = pages.find((page) => page.id === activeId) ?? null;
  // Фильтр, к которому относятся показанные параметры: у выбранного листа он
  // свой, а у листов, что добавят следом, — заданный по умолчанию.
  const currentFilter = activePage?.filter ?? defaultFilter;

  // Зеркало списка страниц для обработчиков. Нужно, чтобы `update` мог
  // собрать изменённую страницу целиком, не вызывая ничего изнутри
  // функции-обновителя состояния: в строгом режиме React выполняет её дважды,
  // и каждый такой побочный вызов уходил в ядро по два раза.
  const pagesRef = useRef<WorkingPage[]>([]);
  useEffect(() => {
    pagesRef.current = pages;
  }, [pages]);

  useEffect(() => {
    api.scannerSupport().then(setScanner).catch(() => setScanner(null));
  }, []);

  // ---------------------------------------------------------------------
  // Добавление страниц
  // ---------------------------------------------------------------------

  /**
   * Добавляет листы из файлов.
   *
   * `scanDpi` отличает скан от снимка, и от этого зависят две вещи.
   *
   * **Границы.** У снимка с телефона лист лежит на столе, и найти его края —
   * ровно то, зачем сюда пришли. У скана краёв нет: лист прижат к стеклу, а
   * «фон» — это крышка, и автоматика начинает обводить то тень от переплёта,
   * то текстовый блок внутри страницы. Поэтому со сканера рамка ставится во
   * весь кадр, а поиск границ остаётся кнопкой — на случай, когда лист
   * действительно лёг криво.
   *
   * **Формат.** Аппарат знает своё разрешение, значит физический размер листа
   * вычисляется из пикселей — и поле формата заполняется само.
   */
  const addSources = useCallback(
    async (paths: string[], scanDpi?: number) => {
      if (!paths.length) return;
      setAdding(true);
      const fromScanner = scanDpi !== undefined;
      const detectBorders = !fromScanner;
      // Тумблер показывает, что произошло на самом деле: рассказывать про
      // автозахват и оставлять переключатель во включённом виде, когда рамка
      // поставлена во весь кадр, — значит врать.
      setAutoDetect(detectBorders);

      // Со сканера лист разворачивается сам, тумблер тут не спрашивают.
      //
      // Сканер отдаёт бумагу так, как её положили на стекло, и «вверх ногами»
      // тут не редкость, а обычное дело — крышку прижимают не глядя. Ждать,
      // что человек сперва полезет в настройки, а потом отсканирует заново, —
      // значит заставлять его сканировать дважды.
      //
      // У снимка из файла всё иначе: там поворот виден в момент выбора файла,
      // и решает человек. Поэтому там правило прежнее — по тумблеру.
      const rotateAuto = fromScanner || autoRotate;
      if (fromScanner) setAutoRotate(true);
      if (fromScanner && scanDpi > 0) setDpi(scanDpi);

      const added: WorkingPage[] = [];

      for (const path of paths) {
        try {
          // Со сканера — всегда без сети, каким бы ни был режим.
          //
          // Рамку оттуда мы всё равно ставим во весь кадр (см. выше), то есть
          // результат поиска отправится в корзину. Гонять ради этого модель
          // на каждый лист пачки — впустую потраченные секунды и полтора
          // мегабайта в памяти. Понадобится — человек нажмёт «Найти границы
          // листа заново», и вот там отработает выбранный режим.
          const analysis = await api.analyseScan(
            path,
            900,
            detectBorders ? detectMode : 'basic-only',
          );

          // Автовращение стоит отдельного вызова: внутри него распознавание,
          // и платить за него, когда оно не нужно, незачем.
          let rotation = 0;
          if (rotateAuto) {
            try {
              const orientation = await api.detectScanOrientation(path);
              rotation = ((orientation.quarters % 4) + 4) % 4;
            } catch {
              // Не вышло — оставляем как есть: лист, повёрнутый наугад, хуже
              // неповёрнутого.
            }
          }

          added.push({
            id: `scan-${++pageCounter}`,
            source: path,
            analysis,
            quad: detectBorders
              ? analysis.boundary.quad
              : fullFrame(analysis.width, analysis.height),
            filter: defaultFilter,
            rotation,
            deskew: true,
            past: [],
            future: [],
            previewing: false,
          });
        } catch (error) {
          notify({
            kind: 'error',
            title: t('dialogs.docScanner.openFailed', { name: baseName(path) }),
            detail: error instanceof Error ? error.message : String(error),
          });
        }
      }

      if (added.length) {
        setPages((current) => [...current, ...added]);
        setActiveId((current) => current ?? added[0].id);

        // Формат подставляем по первому листу пачки: в одном проходе
        // сканируют листы одного размера, а угадывать по каждому — значит
        // менять формат всего документа из-за одного криво легшего.
        if (fromScanner && scanDpi > 0) {
          const first = added[0].analysis;
          setPaper(guessPaper(first.width, first.height, scanDpi));
        }
      }
      setAdding(false);
    },
    [autoRotate, defaultFilter, detectMode, notify, t],
  );

  const pickPhotos = async () => {
    const picked = await withNativeDialog(() => api.pickFiles([api.IMAGE_FILTER], true));
    await addSources(picked);
  };

  // ---------------------------------------------------------------------
  // Предпросмотр
  // ---------------------------------------------------------------------

  const previewToken = useRef(new Map<string, number>());

  const refreshPreview = useCallback(
    async (page: WorkingPage) => {
      const token = (previewToken.current.get(page.id) ?? 0) + 1;
      previewToken.current.set(page.id, token);
      const current = () => previewToken.current.get(page.id) === token;

      setPages((list) =>
        list.map((item) => (item.id === page.id ? { ...item, previewing: true } : item)),
      );
      try {
        const request: ScanPage = {
          id: page.id,
          source: page.source,
          quad: page.quad,
          filter: page.filter,
          rotation: page.rotation,
          deskew: page.deskew,
        };
        const preview = await api.previewScanPage(request, processOptions(page.filter), 700);
        if (!current()) return;
        setPages((list) =>
          list.map((item) =>
            item.id === page.id ? { ...item, preview, previewing: false } : item,
          ),
        );
      } catch (error) {
        if (!current()) return;
        setPages((list) =>
          list.map((item) => (item.id === page.id ? { ...item, previewing: false } : item)),
        );
        // Про сбой говорим вслух.
        //
        // Здесь стоял пустой `catch`, и это скрывало самое важное: когда
        // предпросмотр не сложился, миниатюра молча откатывалась на
        // `analysis.previewDataUrl` — исходный снимок, не тронутый ни
        // обрезкой, ни выпрямлением. В ленте оказывался перекошенный кадр, и
        // выглядело это как «обрезка не работает», хотя не работало
        // что-то другое, и что именно — узнать было нечем.
        notify({
          kind: 'error',
          title: t('dialogs.docScanner.sheetFailed', { page: page.id }),
          detail: error instanceof Error ? error.message : String(error),
        });
      }
    },
    [notify, processOptions, t],
  );

  // Свежий лист обязан получить предпросмотр сам, без правки.
  //
  // Раньше `refreshPreview` вызывался **только** из `update`, то есть после
  // того, как человек что-нибудь поменял. До первой правки миниатюра
  // откатывалась на `analysis.previewDataUrl` — исходный снимок, не тронутый
  // ни обрезкой по углам, ни выравниванием строк. В ленте висел заваленный
  // кадр со столом по краям, ровно тот, ради выпрямления которого всё и
  // затевалось, и выглядело это как «программа ничего не сделала».
  //
  // Обрабатываем по одному листу за проход: пачка из десятка снимков иначе
  // ушла бы в ядро десятью одновременными запросами.
  const previewTried = useRef(new Set<string>());
  useEffect(() => {
    const pending = pages.find(
      (page) => !page.preview && !page.previewing && !previewTried.current.has(page.id),
    );
    if (!pending) return;
    // Отмечаем до вызова: неудачная попытка не должна повторяться вечно —
    // `refreshPreview` в случае отказа просто снимает признак работы, и без
    // отметки этот же лист выбирался бы снова и снова.
    previewTried.current.add(pending.id);
    void refreshPreview(pending);
  }, [pages, refreshPreview]);

  // Смена параметров фильтра меняет картинку на листе: без пересчёта ползунок
  // двигался бы вхолостую, а человек — смотрел бы на прежний результат.
  //
  // Пересчитываются все листы: параметры общие для сеанса, и оставить один
  // лист со старыми порогами значило бы показать в ленте два разных
  // документа.
  const appliedParams = useRef(filterParamsKey);
  useEffect(() => {
    if (appliedParams.current === filterParamsKey) return;
    appliedParams.current = filterParamsKey;
    for (const page of pagesRef.current) {
      void refreshPreview(page);
    }
  }, [filterParamsKey, refreshPreview]);

  const update = useCallback(
    (id: string, change: Partial<WorkingPage>, rebuild = true) => {
      setPages((list) =>
        list.map((page) => {
          if (page.id !== id) return page;
          // В историю попадает только законченная правка. Перетаскивание угла
          // идёт с `rebuild = false` и зовёт `update` на каждое движение мыши:
          // складывать это в стек значило бы, что одно «отменить» сдвигает
          // угол на пиксель назад, и вернуть прежнюю рамку можно было бы разве
          // что сотней нажатий.
          if (!rebuild) return { ...page, ...change };
          return {
            ...page,
            ...change,
            past: [...page.past, snapshot(page)].slice(-HISTORY_DEPTH),
            // Новая правка обрывает отменённую ветку — как везде.
            future: [],
          };
        }),
      );
      if (!rebuild) return;
      const base = pagesRef.current.find((page) => page.id === id);
      if (base) void refreshPreview({ ...base, ...change });
    },
    [refreshPreview],
  );

  /**
   * Ищет границы заново — уже выбранным режимом.
   *
   * Раньше кнопка просто доставала рамку, найденную при добавлении листа. Со
   * снимком это работало, а со сканом — нет: у него поиск при добавлении
   * вообще не запускается, и доставать было нечего. Там же ломался и выбор
   * режима: переключить «Только ИИ» после добавления листа было можно, а
   * применить — нет, потому что старый ответ уже лежал в памяти.
   */
  const redetect = useCallback(
    async (page: WorkingPage) => {
      setRedetecting(true);
      try {
        const analysis = await api.analyseScan(page.source, 900, detectMode);
        update(page.id, { analysis, quad: analysis.boundary.quad });
        if (!analysis.boundary.detected) {
          notify({
            kind: 'error',
            title: t("dialogs.docScanner.edgesNotFound"),
            detail:
              analysis.boundary.note ??
              t("dialogs.docScanner.edgesHint"),
          });
        }
      } catch (error) {
        notify({
          kind: 'error',
          title: t("dialogs.docScanner.edgesFailed"),
          detail: error instanceof Error ? error.message : String(error),
        });
      } finally {
        setRedetecting(false);
      }
    },
    [detectMode, notify, update, t],
  );

  /**
   * Шаг по истории листа.
   *
   * Отмена и повтор устроены одинаково с точностью до направления, поэтому
   * написаны одной функцией: две почти одинаковых копии разошлись бы при
   * первой же правке.
   */
  const step = useCallback(
    (id: string, direction: 'undo' | 'redo') => {
      let restored: WorkingPage | null = null;
      setPages((list) =>
        list.map((page) => {
          if (page.id !== id) return page;
          const from = direction === 'undo' ? page.past : page.future;
          if (from.length === 0) return page;

          const edit = from[from.length - 1];
          const rest = from.slice(0, -1);
          const back = snapshot(page);
          const next: WorkingPage = {
            ...page,
            ...edit,
            past: direction === 'undo' ? rest : [...page.past, back],
            future: direction === 'undo' ? [...page.future, back] : rest,
          };
          restored = next;
          return next;
        }),
      );
      // Предпросмотр пересчитываем снаружи `setPages`: обновление состояния
      // обязано остаться чистым, иначе в строгом режиме React вызовет его
      // дважды — и в ядро уйдут два запроса на одну отмену.
      if (restored) void refreshPreview(restored);
    },
    [refreshPreview],
  );

  const commitCorner = useCallback(
    async (id: string, corner?: keyof Quad) => {
      const page = pagesRef.current.find((item) => item.id === id);
      if (!page) return;
      let quad = page.quad;
      // Сторону притягивать не к чему — просто пересчитываем предпросмотр.
      if (corner && autoDetect) {
        try {
          const snapped = await api.snapScanCorner(page.source, quad[corner]);
          quad = { ...quad, [corner]: snapped };
        } catch {
          // Притягивать не обязательно: оставляем то, что поставил человек.
        }
      }
      update(id, { quad });
    },
    [autoDetect, update],
  );

  const movePage = (from: number, to: number) => {
    if (from === to) return;
    setPages((current) => {
      const next = [...current];
      const [item] = next.splice(from, 1);
      next.splice(to, 0, item);
      return next;
    });
  };

  /**
   * Убирает лист и показывает соседний: следующий, а у последнего —
   * предыдущий. Прежде выбор сбрасывался в пустоту, и вместе с лентой
   * миниатюр (её тогда прятали при одном листе) пропадало всё.
   */
  const removePage = (id: string) => {
    const index = pages.findIndex((page) => page.id === id);
    if (index < 0) return;
    const rest = pages.filter((page) => page.id !== id);
    setPages(rest);
    setActiveId((current) => {
      if (current !== id) return current;
      if (rest.length === 0) return null;
      return rest[Math.min(index, rest.length - 1)].id;
    });
  };

  // ---------------------------------------------------------------------
  // Выдача результата
  // ---------------------------------------------------------------------

  const toRequests = (): ScanPage[] =>
    pages.map((page) => ({
      id: page.id,
      source: page.source,
      quad: page.quad,
      filter: page.filter,
      rotation: page.rotation,
      deskew: page.deskew,
    }));

  const exportOptions = () => ({ dpi, paper, process: processOptions() });

  const exportPdf = async () => {
    if (!pages.length) return;
    const suggested = await api.suggestOutput(pages[0].source, 'скан', 'pdf'); // lang-allow: суффикс имени выходного файла
    const output = await withNativeDialog(() => api.pickSavePath(suggested));
    if (!output) return;

    const outcome = await exporting.run(() =>
      api.exportScanPdf(toRequests(), output, exportOptions()),
    );
    if (outcome) {
      notify({
        kind: 'success',
        title: t("dialogs.docScanner.assembled"),
        detail: `${pagesLabel(pages.length)} · ${dpi} dpi`,
        outputs: outcome.outputs,
      });
      await openFiles(outcome.outputs);
    }
  };

  const exportImages = async () => {
    if (!pages.length) return;
    const dir = await withNativeDialog(() => api.pickDirectory(t("dialogs.docScanner.saveImagesTitle")));
    if (!dir) return;

    const outcome = await exporting.run(() =>
      api.exportScanImages(toRequests(), dir, 'jpg', exportOptions()),
    );
    if (outcome) {
      notify({
        kind: 'success',
        title: t('tools.data.filesSaved', { count: outcome.outputs.length }),
        outputs: outcome.outputs,
      });
    }
  };

  /**
   * Вставляет отсканированное в уже открытый документ.
   *
   * Собирается это из готовых кирпичей: страницы уходят во временный PDF, а
   * затем документ пересобирается объединением трёх кусков — «до», «скан»,
   * «после». Отдельной операции в ядре для этого не нужно, а правка ложится в
   * историю документа наравне с остальными и отменяется тем же Ctrl+Z.
   */
  const insertIntoDocument = async () => {
    if (!active || !pages.length) return;
    const total = active.info?.pageCount ?? 0;

    const scratch = await api.scratchDocument(`${active.name}-скан`, 'pdf'); // lang-allow: суффикс имени выходного файла
    const built = await exporting.run(() =>
      api.exportScanPdf(toRequests(), scratch, exportOptions()),
    );
    if (!built) return;

    const at =
      insertAt === 'start'
        ? 0
        : insertAt === 'end'
          ? total
          : clamp(view.page, 0, total);

    const done = await editInPlace(active, t("dialogs.docScanner.insertTask"), (source, output) => {
      const parts: SourceRef[] = [];
      if (at > 0) parts.push({ ...source, pages: `1-${at}` });
      parts.push({ path: scratch });
      if (at < total) parts.push({ ...source, pages: `${at + 1}-${total}` });
      // Закладки здесь не нужны: это одна правка одного документа, а не
      // сборник из нескольких файлов.
      return api.mergeDocuments(parts, { addBookmarks: false }, output);
    });

    if (done) {
      notify({
        kind: 'success',
        title: t('dialogs.docScanner.insertedPages', { count: pages.length }),
        detail: t('tools.common.saveToApply'),
      });
      close();
    }
  };

  /**
   * Подтверждение на экране итогов: сохраняем ровно то, что человек выбрал до
   * него. Экран закрывается сразу, чтобы сборка шла на виду — с полосой хода и
   * ошибкой в левой панели, как и раньше.
   */
  const confirmSave = () => {
    const what = pending;
    setPending(null);
    if (what === 'pdf') void exportPdf();
    else if (what === 'images') void exportImages();
    else if (what === 'insert') void insertIntoDocument();
  };

  const canScan = scanner?.available ?? false;

  // Вид с фильтром для шторки — по готовой рамке, а не на каждое движение
  // угла: тяжёлое считается, когда жест закончился (см. «Грабли» про
  // тяжёлую операцию на движении мыши). Ответы нумеруются, устаревшие
  // отбрасываются.
  const filterToken = useRef(0);
  const filterSource = activePage?.source ?? null;
  const filterKind = activePage?.filter ?? 'original';
  const filterQuad = activePage ? JSON.stringify(activePage.quad) : '';
  useEffect(() => {
    const token = ++filterToken.current;
    if (!filterSource || filterKind === 'original') {
      setFiltered(null);
      return;
    }
    const timer = window.setTimeout(() => {
      api
        .scanFilteredFrame(
          filterSource,
          filterKind,
          JSON.parse(filterQuad) as Quad,
          1600,
          processOptions(filterKind),
        )
        .then((frame) => {
          if (token === filterToken.current) setFiltered(frame);
        })
        .catch(() => {
          if (token === filterToken.current) setFiltered(null);
        });
    }, 350);
    return () => window.clearTimeout(timer);
  }, [filterSource, filterKind, filterQuad, filterParamsKey, processOptions]);

  // Меню кадра по правой кнопке: поворот, выравнивание, границы, удаление —
  // у самого листа, а не только в ряду значков над ним.
  const frameMenu = (event: ReactMouseEvent) => {
    if (!activePage) return;
    event.preventDefault();
    const page = activePage;
    setMenu({
      position: { x: event.clientX, y: event.clientY },
      actions: [
        {
          id: 'cw',
          label: t("dialogs.docScanner.rotateCw"),
          icon: RotateCw,
          onSelect: () => update(page.id, { rotation: (page.rotation + 1) % 4 }),
        },
        {
          id: 'ccw',
          label: t("dialogs.docScanner.rotateCcw"),
          icon: RotateCcw,
          onSelect: () => update(page.id, { rotation: (page.rotation + 3) % 4 }),
        },
        {
          id: 'auto-rotate',
          label: t("dialogs.docScanner.autoRotate"),
          icon: Wand2,
          onSelect: () => void autoRotatePage(page),
        },
        {
          id: 'deskew',
          label: page.deskew ? t("dialogs.docScanner.noDeskew") : t("dialogs.docScanner.deskew"),
          icon: Ruler,
          checked: !page.deskew,
          onSelect: () => update(page.id, { deskew: !page.deskew }),
        },
        'separator',
        {
          id: 'borders',
          label: t("dialogs.docScanner.findEdges"),
          icon: Crop,
          onSelect: () => void redetect(page),
        },
        {
          id: 'full',
          label: t("dialogs.docScanner.fullFrame"),
          icon: Maximize2,
          onSelect: () => update(page.id, { quad: fullFrame(page.analysis.width, page.analysis.height) }),
        },
        ...(page.filter !== 'original'
          ? [
              {
                id: 'compare',
                label: compare ? t("dialogs.docScanner.hideCompare") : t("dialogs.docScanner.compare"),
                icon: Columns2,
                onSelect: () => setCompare((value) => !value),
              },
            ]
          : []),
        'separator',
        {
          id: 'remove',
          label: t("dialogs.docScanner.removeSheet"),
          icon: Trash2,
          danger: true,
          hint: 'Delete',
          onSelect: () => removePage(page.id),
        },
      ],
    });
  };

  // Delete — убрать выбранный лист, как в любом списке. На экране итогов
  // клавиша не работает: за ним листов не видно, и удалить один из них вслепую
  // значит потерять работу.
  useEffect(() => {
    if (!activeId || pending) return;
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== 'Delete') return;
      const target = event.target as HTMLElement | null;
      if (target && (target.tagName === 'INPUT' || target.tagName === 'TEXTAREA' || target.isContentEditable)) return;
      event.preventDefault();
      removePage(activeId);
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  });

  // Escape на экране итогов — назад к правке. Закрыть его значит отказаться от
  // сохранения, а не потерять листы, поэтому отказ здесь безопасен.
  useEffect(() => {
    if (!pending) return;
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      event.preventDefault();
      setPending(null);
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [pending]);

  // Увеличение сбрасывается при переходе на другой лист: то, что осталось от
  // прошлого снимка, на новом только сбивает.
  useEffect(() => {
    setZoom(1);
    setPan({ x: 0, y: 0 });
  }, [activeId]);

  /**
   * Разворачивает выбранный лист по направлению строк.
   *
   * До этого автовращение существовало только как настройка и срабатывало
   * **единственный раз** — в миг добавления листа. Включённое после, оно не
   * делало ничего: страницы уже добавлены, а заново их никто не разбирает. Со
   * стороны это и выглядит как «автовращение не работает».
   *
   * Кнопка снимает и вторую беду: у скана поворот виден сразу, и человеку
   * нужно нажать здесь и сейчас, а не рыться в настройках, добавлять лист
   * заново и надеяться.
   */
  const [rotating, setRotating] = useState(false);
  const autoRotatePage = useCallback(
    async (page: WorkingPage) => {
      setRotating(true);
      try {
        const orientation = await api.detectScanOrientation(page.source);
        const quarters = ((orientation.quarters % 4) + 4) % 4;
        if (quarters === 0) {
          notify({
            kind: 'success',
            title: t("dialogs.docScanner.orientationOk"),
            detail: orientation.note ?? t("dialogs.docScanner.noRotation"),
          });
          return;
        }
        update(page.id, { rotation: (page.rotation + quarters) % 4 });
        if (!orientation.confident && orientation.note) {
          notify({ kind: 'warning', title: t("dialogs.docScanner.rotationUncertain"), detail: orientation.note });
        }
      } catch (error) {
        notify({
          kind: 'error',
          title: t("dialogs.docScanner.rotationFailed"),
          detail: error instanceof Error ? error.message : String(error),
        });
      } finally {
        setRotating(false);
      }
    },
    [notify, update, t],
  );

  // Щелчок мимо закрывает панель настроек. Слушатель на документе, а не
  // подложка во весь экран: подложка ловит и колесо, и панель под ней
  // перестаёт прокручиваться — на этом уже обжигались.
  const settingsRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!settingsOpen) return;
    const onDown = (event: PointerEvent) => {
      if (settingsRef.current?.contains(event.target as Node)) return;
      setSettingsOpen(false);
    };
    document.addEventListener('pointerdown', onDown, true);
    return () => document.removeEventListener('pointerdown', onDown, true);
  }, [settingsOpen]);

  // Единый путь «мимо» — щелчок по подложке и щелчок за пределами окна
  // приложения. Закрываем только когда терять нечего: листы в окне — это
  // работа, которую человек ещё не сохранил, и выбрасывать её молча нельзя.
  // На экране итогов «мимо» означает «вернуться к правке».
  const dismiss = useCallback(() => {
    if (pending) {
      setPending(null);
      return;
    }
    if (pages.length === 0) {
      close();
      return;
    }
    notify({
      kind: 'warning',
      title: t("dialogs.docScanner.unsavedTitle"),
      detail:
        t("dialogs.docScanner.unsavedBody"),
    });
  }, [close, notify, pages.length, pending, t]);

  useEscape(dismiss, !pending);

  // Щелчок за пределами окна приложения (по рабочему столу, по чужому окну) до
  // DOM не доходит: подложка нарисована в этом же окне. Ловит его потеря фокуса
  // окном и ведёт тем же путём, что и щелчок по подложке, — с предупреждением о
  // несохранённых листах. Пока открыт нативный диалог или идёт сканирование,
  // фокус теряется по делу, и щелчком это не считается. Пока окно гаснет,
  // подписка снята.
  const blurred = useRef(false);
  useEffect(() => {
    if (closing) return;
    const onBlur = () => {
      if (nativeDialogs.current > 0 || scanOpen) return;
      // Одна потеря фокуса — одно действие: событие может прийти дважды, а
      // второй раз — уже после того, как окно начало гаснуть.
      if (blurred.current) return;
      blurred.current = true;
      dismiss();
    };
    const onFocus = () => {
      blurred.current = false;
    };
    window.addEventListener('blur', onBlur);
    window.addEventListener('focus', onFocus);
    return () => {
      window.removeEventListener('blur', onBlur);
      window.removeEventListener('focus', onFocus);
    };
  }, [closing, dismiss, scanOpen]);

  return (
    // Окно, а не весь экран. Размер задан содержимым: панель настроек — 340
    // точек, кадру хватает тысячи, и растягивать окно во всю ширину монитора
    // значит окружить лист пустотой. Потолок в долях экрана нужен для
    // ноутбучных разрешений, где иначе окно вылезло бы за края.
    <div
      className={clsx(
        'fixed inset-0 z-50 flex items-center justify-center bg-black/60 p-6',
        closing && 'mp-anim-backdrop-out',
      )}
      onPointerDown={(event) => {
        // Щелчок мимо карточки. Дальше — тот же путь, что у потери фокуса
        // окном: щелчок за пределами окна приложения до DOM не доходит, и его
        // ловит `blur`.
        if (event.target !== event.currentTarget) return;
        dismiss();
      }}
    >
      <div
        ref={card}
        role="dialog"
        aria-modal="true"
        aria-label={t("dialogs.scan.title")}
        tabIndex={-1}
        className={clsx(
          'relative flex h-full max-h-[min(92vh,860px)] w-full max-w-[min(96vw,1180px)] overflow-hidden rounded-2xl border border-line-mid bg-sunken shadow-2xl',
          closing ? 'mp-anim-dialog-out' : 'mp-anim-dialog',
        )}
      >
      {/* ===============================================================
          Левая панель: всё, что задают до нажатия кнопки
          =============================================================== */}
      <aside className="flex w-[340px] shrink-0 flex-col border-r border-line bg-base/40">
        <header className="flex shrink-0 items-center justify-between gap-2 border-b border-line px-4 py-3">
          <div className="flex min-w-0 items-center gap-2">
            <ScanLine className="h-5 w-5 shrink-0 text-accent-soft-fg" />
            <h2 className="truncate text-sm font-semibold text-primary">{t("dialogs.docScanner.title")}</h2>
          </div>

          {/* Настройки сеанса — под значком, а не в общем списке.
              Автозахват, автовращение и выравнивание задают один раз и
              забывают; лежа в одном ряду с цветом и разрешением, они
              отвлекали от того, что меняют на каждом листе. Крестика закрытия
              здесь больше нет: он в правом верхнем углу окна. */}
          <div ref={settingsRef} className="relative flex shrink-0 items-center gap-1">
            <IconButton
              icon={<Settings2 className="h-4 w-4" />}
              label={t("dialogs.docScanner.processing")}
              active={settingsOpen}
              onClick={() => setSettingsOpen((value) => !value)}
            />

            {settingsOpen && (
              <div className="absolute right-0 top-full z-20 mt-2 w-72 space-y-3 rounded-xl border border-line bg-sunken p-4 shadow-2xl">
                <p className="text-[11px] font-semibold uppercase tracking-wider text-muted">
                  {t('dialogs.docScanner.processing')}</p>
                <Switch
                  checked={autoDetect}
                  onChange={setAutoDetect}
                  label={t("dialogs.docScanner.autoCapture")}
                  hint={t("dialogs.docScanner.autoCaptureHint")}
                />
                <Field
                  label={t("dialogs.docScanner.detectMode")}
                  hint={t("dialogs.docScanner.detectModeHint")}
                >
                  <Select<DetectMode>
                    value={detectMode}
                    onChange={setDetectMode}
                    options={[
                      { value: 'auto', label: t("dialogs.docScanner.detectMode.auto") },
                      { value: 'basic-only', label: t("dialogs.docScanner.detectMode.basic") },
                      { value: 'ai-only', label: t("dialogs.docScanner.detectMode.ai") },
                    ]}
                  />
                </Field>
                <Switch
                  checked={autoRotate}
                  onChange={setAutoRotate}
                  label={t("dialogs.docScanner.autoRotateSheet")}
                  hint={t("dialogs.docScanner.autoRotateSheetHint")}
                />
                <Switch
                  checked={activePage?.deskew ?? true}
                  disabled={!activePage}
                  onChange={(value) => activePage && update(activePage.id, { deskew: value })}
                  label={t("dialogs.docScanner.deskew")}
                  hint={t("dialogs.docScanner.deskewHint")}
                />
                <Field
                  label={t("dialogs.docScanner.nameTemplate")}
                  hint={t("dialogs.scan.nameTemplateHint")}
                >
                  <TextInput value={nameTemplate} onChange={setNameTemplate} />
                </Field>
              </div>
            )}
          </div>
        </header>

        <div className="min-h-0 flex-1 space-y-6 overflow-y-auto px-4 py-4">
          {/* --- Источник --- */}
          <section className="space-y-2">
            <h3 className="text-sm font-semibold text-primary">{t("dialogs.docScanner.source")}</h3>
            <div className="grid grid-cols-2 gap-2">
              <Button
                variant="secondary"
                icon={<Plus className="h-3.5 w-3.5" />}
                loading={adding}
                disabled={adding}
                title={t("dialogs.docScanner.choosePhotos")}
                onClick={() => void pickPhotos()}
                full
              >
                {t('dialogs.docScanner.uploadPhoto')}</Button>
              <Button
                variant="secondary"
                icon={<ScanLine className="h-3.5 w-3.5" />}
                title={canScan ? t("dialogs.docScanner.scanSheet") : t("dialogs.docScanner.noScanners")}
                onClick={() => setScanOpen(true)}
                full
              >
                {t('catalog.tool.scanner.label')}</Button>
            </div>
            {scanner?.note && (
              <Callout kind={canScan ? 'info' : 'warning'}>{scanner.note}</Callout>
            )}
          </section>

          {/* --- Цветовой режим ---
              Радиокнопки, а не сетка плиток: вариантов четыре, они
              взаимоисключающие, и подпись у каждого длиннее, чем влезает в
              плитку. Действует на выбранный лист и запоминается для тех, что
              добавят следом, — фильтр в приложении задаётся ровно здесь и
              больше нигде. */}
          <section className="space-y-2">
            <h3 className="text-sm font-semibold text-primary">{t("dialogs.docScanner.colourMode")}</h3>
            <div className="space-y-0.5">
              {FILTER_OPTIONS.map((option) => (
                <Radio
                  key={option.value}
                  name="scan-filter"
                  checked={(activePage?.filter ?? defaultFilter) === option.value}
                  onChange={() => {
                    setDefaultFilter(option.value);
                    if (activePage) update(activePage.id, { filter: option.value });
                  }}
                  label={t(option.label)}
                  hint={t(option.hint)}
                />
              ))}
            </div>
          </section>

          {/* --- Параметры фильтра ---
              Пороги задавались только умолчаниями, и подправить их было нечем:
              человек видел «грязный» фон или «съеденную» строку и мог только
              сменить фильтр целиком. Показываются только те, что на что-то
              влияют: у «Цветного документа» палитра и пороги, у
              «Чёрно-белого» — сила бинаризации. */}
          {(currentFilter === 'magic-color' || currentFilter === 'black-and-white') && (
            <section className="space-y-3">
              <h3 className="text-sm font-semibold text-primary">{t("dialogs.docScanner.filterParams")}</h3>
              {currentFilter === 'black-and-white' && (
                <FilterSlider
                  label={t("dialogs.docScanner.binarization")}
                  hint={t("dialogs.docScanner.binarizationHint")}
                  value={settings.scan.binarizationStrength}
                  min={0.05}
                  max={0.5}
                  step={0.01}
                  format={(value) => value.toFixed(2)}
                  onChange={(value) => settings.setScan({ binarizationStrength: value })}
                />
              )}
              {currentFilter === 'magic-color' && (
                <>
                  <FilterSlider
                    label={t("dialogs.docScanner.palette")}
                    hint={t("dialogs.docScanner.paletteHint")}
                    value={settings.scan.paletteSize}
                    min={2}
                    max={16}
                    step={1}
                    format={(value) => String(Math.round(value))}
                    onChange={(value) => settings.setScan({ paletteSize: Math.round(value) })}
                  />
                  <FilterSlider
                    label={t("dialogs.docScanner.valueThreshold")}
                    hint={t("dialogs.docScanner.valueThresholdHint")}
                    value={settings.scan.valueThreshold}
                    min={0.05}
                    max={0.6}
                    step={0.01}
                    format={(value) => value.toFixed(2)}
                    onChange={(value) => settings.setScan({ valueThreshold: value })}
                  />
                  <FilterSlider
                    label={t("dialogs.docScanner.saturationThreshold")}
                    hint={t("dialogs.docScanner.saturationThresholdHint")}
                    value={settings.scan.saturationThreshold}
                    min={0.05}
                    max={0.8}
                    step={0.01}
                    format={(value) => value.toFixed(2)}
                    onChange={(value) => settings.setScan({ saturationThreshold: value })}
                  />
                </>
              )}
            </section>
          )}

          {/* --- Формат листа --- */}
          <section className="space-y-2">
            <h3 className="text-sm font-semibold text-primary">{t("dialogs.docScanner.sheetFormat")}</h3>
            <Select
              value={paper}
              onChange={(value) => setPaper(value as ScanPaper)}
              options={PAPERS.map((option) => ({ value: option.value, label: t(option.label) }))}
            />
            <p className="text-[11px] leading-snug text-muted">
              {paper === 'auto'
                ? t('dialogs.docScanner.sizeFromShot', { dpi: dpi })
                : t("dialogs.docScanner.sizeForced")}
            </p>

            {/*
              Показываем, каким лист выйдет на самом деле.

              Без этой строки ошибка обнаруживалась только в собранном
              документе — и не как ошибка, а как «зум ведёт себя странно»: у
              страницы в 122 мм подгонка по ширине честно выставляет 243 %, и
              виноватым выглядит просмотрщик. Причина же в другом конце: если
              разрешение не то, в котором снимали, физический размер уезжает
              во столько же раз.
            */}
            {activePage && paper === 'auto' && (
              <p
                className={clsx(
                  'text-[11px] leading-snug',
                  looksOdd(activePage, dpi) ? 'text-warning-fg' : 'text-muted',
                )}
              >
                {t('dialogs.docScanner.sheetWillBe')}{sheetMillimetres(activePage, dpi)}
                {looksOdd(activePage, dpi) && t("dialogs.docScanner.sheetSizeOdd")}
              </p>
            )}
          </section>

          {active && (
            <section className="space-y-2">
              <h3 className="text-sm font-semibold text-primary">{t("dialogs.docScanner.insertion")}</h3>
              <Field label={t("dialogs.docScanner.insertWhere")} hint={t('dialogs.docScanner.insertHint', { name: active.name, page: view.page })}>
                <Select
                  value={insertAt}
                  onChange={(value) => setInsertAt(value as InsertPosition)}
                  options={[
                    { value: 'end', label: t("dialogs.docScanner.insert.end") },
                    { value: 'start', label: t("dialogs.docScanner.insert.start") },
                    { value: 'after-current', label: t('dialogs.docScanner.insert.after', { page: view.page }) },
                  ]}
                />
              </Field>
            </section>
          )}

          {/* Ошибка — в теле окна, а не только во всплывашке: уведомление
              живёт несколько секунд и уезжает, а окно сканера остаётся
              открытым, и человек должен видеть, что сборка не вышла, там
              же, где он её запускал. */}
          {exporting.error &&
            (exporting.missingTool ? (
              <MissingToolNotice error={exporting.error} />
            ) : (
              <Callout kind="danger" title={t('ui.failed')}>
                {exporting.error}
              </Callout>
            ))}

          {exporting.result && <OutcomeSummary outcome={exporting.result} />}
        </div>

        {/* Выдача — внизу, всегда на виду: до неё не нужно прокручивать
            настройки, а счётчик рядом отвечает на вопрос «сколько листов
            уйдёт», не заставляя пересчитывать миниатюры.

            Кнопка с флажком, а не три равноправные: почти всегда собирают
            PDF, и ставить рядом с ним два редких способа значит делить
            внимание поровну между неравным.

            Нажатие открывает экран итоговых листов: сохранение начинается
            только после подтверждения, а не сразу уводит в диалог. */}
        <div className="flex shrink-0 items-center gap-2 border-t border-line px-4 py-3">
          <Badge tone={pages.length ? 'blue' : undefined}>{pagesLabel(pages.length)}</Badge>
          <div className="min-w-0 flex-1">
            <SplitButton
              variant="primary"
              icon={<FileDown className="h-3.5 w-3.5" />}
              disabled={!pages.length}
              loading={exporting.running}
              title={t("dialogs.docScanner.buildPdf")}
              onClick={() => setPending('pdf')}
              items={[
                {
                  label: t("dialogs.docScanner.saveImages"),
                  hint: t("dialogs.docScanner.saveImagesHint"),
                  icon: <Images className="h-3.5 w-3.5" />,
                  onClick: () => setPending('images'),
                },
                {
                  label: t("dialogs.docScanner.insertOpen"),
                  hint: active ? t('dialogs.docScanner.insertOpenHint', { name: active.name }) : t("dialogs.docScanner.needOpenDoc"),
                  icon: <FileInput className="h-3.5 w-3.5" />,
                  disabled: !active,
                  onClick: () => setPending('insert'),
                },
              ]}
            >
              {t('dialogs.docScanner.buildPdfButton')}</SplitButton>
          </div>
        </div>
      </aside>

      {/* ===============================================================
          Правая часть: лента листов, кадр, состояние
          =============================================================== */}
      <main className="flex min-w-0 flex-1 flex-col">
        {/* Шапка правой части: слева — кто поставил рамку, справа — крестик
            закрытия.

            Строка описывает **поиск**, а не текущую рамку: углы человек мог
            уже подвинуть, да и со сканера рамка ставится во весь кадр
            независимо от того, что нашлось. Раньше пояснение из ядра
            (`boundary.note`) не показывалось нигде вовсе — «нашли по
            содержимому» и «нашли край листа» выглядели снаружи одинаково.

            Крестик переехал сюда из шапки левой панели: закрытие ищут в правом
            верхнем углу окна, а там он оказывался на середине. */}
        <div className="flex shrink-0 items-center justify-between gap-3 border-b border-line py-1.5 pl-4 pr-3">
          <span
            className={clsx(
              'min-w-0 truncate text-[11px]',
              activePage
                ? redetecting
                  ? 'text-muted'
                  : boundarySummary(activePage.analysis.boundary).tone
                : 'text-faint',
            )}
          >
            {activePage
              ? redetecting
                ? t("dialogs.docScanner.searchingEdges")
                : boundarySummary(activePage.analysis.boundary).text
              : ''}
          </span>
          <IconButton icon={<X className="h-4 w-4" />} label={t('common.close')} onClick={close} />
        </div>

        <div className="flex min-h-0 flex-1">
          {/* Лента листов — наша, в образце её нет.
              Держать в голове порядок десятка снимков нельзя, а «1 из 8» на
              это не отвечает: неясно, что было на седьмом. Миниатюра
              показывает обработанный вид, перетаскиванием меняется порядок. */}
          {pages.length > 0 && (
            <div
              title={t("dialogs.docScanner.pagesTitle")}
              className="w-[76px] shrink-0 space-y-2 overflow-y-auto border-r border-line p-2"
            >
              {pages.map((page, index) => (
                <div
                  key={page.id}
                  draggable
                  onDragStart={() => setDragIndex(index)}
                  onDragOver={(event) => event.preventDefault()}
                  onDrop={() => {
                    if (dragIndex !== null && dragIndex !== index) movePage(dragIndex, index);
                    setDragIndex(null);
                  }}
                  onClick={() => setActiveId(page.id)}
                  className={clsx(
                    'group relative cursor-pointer rounded-lg border-2 bg-base p-1 transition-colors',
                    page.id === activeId
                      ? 'border-accent'
                      : 'border-line hover:border-line-strong',
                  )}
                >
                  {/*
                    Поворот здесь не применяется: ядро поворачивает снимок само
                    и присылает уже развёрнутым. Второй поворот средствами CSS
                    разворачивал его ещё раз — лист приезжал лежащим на боку, и
                    выглядело это как несработавшая кнопка.
                  */}
                  <img
                    src={page.preview?.dataUrl ?? page.analysis.previewDataUrl}
                    alt={t('dialogs.docScanner.sheetLabel', { index: index + 1 })}
                    className="block w-full rounded"
                  />
                  <Tooltip label={t("dialogs.docScanner.removeSheet")} className="absolute right-0.5 top-0.5">
                    <button
                      type="button"
                      aria-label={t('dialogs.docScanner.removeSheetNumber', { index: index + 1 })}
                      onClick={(event) => {
                        event.stopPropagation();
                        removePage(page.id);
                      }}
                      className="hidden h-5 w-5 items-center justify-center rounded-full bg-sunken/85 text-secondary shadow transition-colors hover:bg-danger hover:text-danger-on group-hover:flex"
                    >
                      <X className="h-3.5 w-3.5" />
                    </button>
                  </Tooltip>
                  <div className="mt-1 flex items-center justify-between px-0.5">
                    <span className="text-[10px] tabular-nums text-muted">{index + 1}</span>
                    {page.previewing && <Spinner className="h-2.5 w-2.5 text-accent-soft-fg" />}
                    {page.analysis.quality.isBlurry && (
                      <AlertTriangle className="h-3.5 w-3.5 text-warning-fg" aria-label={t("dialogs.docScanner.blurryShot")} />
                    )}
                  </div>
                </div>
              ))}
              <Tooltip label={t("dialogs.signature.mode.photo")} className="block">
                <button
                  type="button"
                  disabled={adding}
                  onClick={() => void pickPhotos()}
                  className="flex h-14 w-full items-center justify-center rounded-lg border-2 border-dashed border-line text-faint transition-colors hover:border-accent-strong hover:text-accent-soft-fg disabled:opacity-50"
                >
                  {adding ? <Spinner className="h-4 w-4" /> : <Plus className="h-4 w-4" />}
                </button>
              </Tooltip>
            </div>
          )}

          {activePage ? (
            <CropEditor
              page={activePage}
              onChange={(quad) => update(activePage.id, { quad }, false)}
              onCommit={(corner) => void commitCorner(activePage.id, corner)}
              zoom={zoom}
              setZoom={setZoom}
              pan={pan}
              setPan={setPan}
              filtered={compare && activePage.filter !== 'original' ? filtered : null}
              split={split}
              onSplit={setSplit}
              onMenu={frameMenu}
            />
          ) : (
            <div className="flex flex-1 flex-col items-center justify-center px-6 text-center">
              <ScanLine className="mb-3 h-10 w-10 text-disabled" />
              <p className="text-sm text-secondary">{t("dialogs.docScanner.emptyTitle")}</p>
              <p className="mt-1 max-w-md text-[11px] leading-relaxed text-faint">
                {t('dialogs.docScanner.emptyHint')}</p>
            </div>
          )}
        </div>

        {/* Действия над листом — под кадром, с подписями. Раньше это был ряд
            значков над кадром: их не замечали, а по значку без подписи нельзя
            догадаться, что он делает. Подпись видна сразу, а подсказка по
            наведению объясняет подробности. */}
        <div className="flex shrink-0 flex-wrap items-center justify-center gap-1.5 border-t border-line px-3 py-2">
          <ToolbarButton
            icon={Crop}
            label={t("dialogs.docScanner.findEdges")}
            caption={t("dialogs.docScanner.edges")}
            disabled={!activePage || redetecting}
            onClick={() => activePage && void redetect(activePage)}
          />
          <ToolbarButton
            icon={Maximize2}
            label={t("dialogs.docScanner.fullFrame")}
            caption={t("dialogs.docScanner.fullFrameCaption")}
            disabled={!activePage}
            onClick={() =>
              activePage &&
              update(activePage.id, {
                quad: fullFrame(activePage.analysis.width, activePage.analysis.height),
              })
            }
          />
          <ToolbarButton
            icon={RotateCw}
            label={t('dialogs.docScanner.rotateQuarter')}
            caption={t("dialogs.transform.rotate")}
            disabled={!activePage}
            onClick={() =>
              activePage && update(activePage.id, { rotation: (activePage.rotation + 1) % 4 })
            }
          />
          <ToolbarButton
            icon={Wand2}
            label={t("dialogs.docScanner.autoRotate")}
            caption={t("dialogs.docScanner.autoRotateCaption")}
            disabled={!activePage || rotating}
            onClick={() => activePage && void autoRotatePage(activePage)}
          />

          <span className="mx-0.5 h-5 w-px bg-line" />

          <ToolbarButton
            icon={Undo2}
            label={t("dialogs.docScanner.undo")}
            caption={t("dialogs.docScanner.undoCaption")}
            disabled={!activePage?.past.length}
            onClick={() => activePage && step(activePage.id, 'undo')}
          />
          <ToolbarButton
            icon={Redo2}
            label={t("dialogs.docScanner.redo")}
            caption={t("dialogs.docScanner.redoCaption")}
            disabled={!activePage?.future.length}
            onClick={() => activePage && step(activePage.id, 'redo')}
          />

          <span className="mx-0.5 h-5 w-px bg-line" />

          <ToolbarButton
            icon={Trash2}
            label={t("dialogs.docScanner.removeSheet")}
            caption={t("dialogs.docScanner.removeCaption")}
            danger
            disabled={!activePage}
            onClick={() => activePage && removePage(activePage.id)}
          />
        </div>

        {/* Строка состояния под кадром: слева номер листа, по центру
            переключение точками, справа увеличение. Точки — для двух-трёх
            листов, когда лента ещё не нужна. */}
        <div className="flex shrink-0 items-center justify-between gap-4 border-t border-line px-4 py-2">
          <span className="w-24 shrink-0 text-xs tabular-nums text-secondary">
            {activePage ? t('tools.model.bytesOf', { done: pages.indexOf(activePage) + 1, total: pages.length }) : '—'}
          </span>

          <div className="flex min-w-0 items-center gap-1.5">
            {pages.map((page) => (
              <button
                key={page.id}
                type="button"
                aria-label={t('dialogs.docScanner.sheetLabel', { index: pages.indexOf(page) + 1 })}
                onClick={() => setActiveId(page.id)}
                className={clsx(
                  'h-1.5 w-1.5 rounded-full transition-colors',
                  page.id === activeId
                    ? 'bg-accent'
                    : 'bg-line-strong hover:bg-faint',
                )}
              />
            ))}
          </div>

          <div className="flex shrink-0 items-center gap-1">
            <ToolbarButton
              icon={Columns2}
              label={compare ? t("dialogs.docScanner.hideCompare") : t('dialogs.docScanner.compareWithOriginal')}
              active={compare && activePage?.filter !== 'original'}
              disabled={!activePage || activePage.filter === 'original'}
              onClick={() => setCompare((value) => !value)}
            />
            <span className="mx-1 h-5 w-px bg-panel" />
            <Search className="mr-0.5 h-3.5 w-3.5 text-faint" />
            <ToolbarButton
              icon={ZoomOut}
              label={t("dialogs.print.zoomOut")}
              disabled={!activePage || zoom <= 1}
              onClick={() => setZoom((value) => clamp(value / 1.4, 1, 8))}
            />
            <Tooltip label={t("dialogs.docScanner.resetZoom")}>
              <button
                type="button"
                onClick={() => {
                  setZoom(1);
                  setPan({ x: 0, y: 0 });
                }}
                className="w-12 rounded px-1 py-1 text-center text-xs tabular-nums text-secondary transition-colors hover:bg-panel hover:text-primary"
              >
                {Math.round(zoom * 100)} %
              </button>
            </Tooltip>
            <ToolbarButton
              icon={ZoomIn}
              label={t("dialogs.print.zoomIn")}
              disabled={!activePage || zoom >= 8}
              onClick={() => setZoom((value) => clamp(value * 1.4, 1, 8))}
            />
          </div>
        </div>
        </main>

        {/* Экран итогов перед сохранением — в этом же окне, поверх обеих
            колонок. Пока он открыт, правки невозможны: человек видит ровно то,
            что уйдёт в документ, и подтверждает. Картинки берутся из уже
            посчитанного предпросмотра листа, поэтому экран открывается сразу. */}
        {pending && (
          <div
            role="dialog"
            aria-modal="true"
            aria-label={t("dialogs.docScanner.checkSheets")}
            className="absolute inset-0 z-30 flex flex-col bg-sunken"
          >
            <header className="flex shrink-0 items-start gap-2.5 border-b border-line px-5 py-3">
              <span className="flex h-7 w-7 shrink-0 items-center justify-center rounded-lg bg-accent-soft text-accent-soft-fg">
                <Eye className="h-4 w-4" />
              </span>
              <div className="min-w-0 flex-1">
                <h2 className="text-sm font-semibold text-primary">{t("dialogs.docScanner.checkSheets")}</h2>
                <p className="mt-0.5 text-[11px] leading-relaxed text-muted">
                  {t('dialogs.docScanner.checkHint')}</p>
              </div>
              <IconButton
                icon={<X className="h-4 w-4" />}
                label={t("dialogs.docScanner.backToEdit")}
                onClick={() => setPending(null)}
              />
            </header>

            <div className="min-h-0 flex-1 overflow-y-auto px-5 py-4">
              <div className="grid grid-cols-[repeat(auto-fill,minmax(190px,1fr))] gap-4">
                {pages.map((page, index) => (
                  <figure key={page.id} className="flex flex-col items-center gap-1.5">
                    <Tooltip label={t("dialogs.docScanner.backToSheet")} className="w-full">
                      <button
                        type="button"
                        aria-label={t('dialogs.docScanner.backToSheetNumber', { index: index + 1 })}
                        onClick={() => {
                          setActiveId(page.id);
                          setPending(null);
                        }}
                        className="relative flex min-h-[6rem] w-full items-center justify-center rounded-lg border border-line bg-base p-2 transition-colors hover:border-line-strong"
                      >
                        <img
                          src={page.preview?.dataUrl ?? page.analysis.previewDataUrl}
                          alt={t('dialogs.docScanner.sheetLabel', { index: index + 1 })}
                          className="max-h-72 max-w-full rounded"
                        />
                        {page.previewing && (
                          <span className="absolute right-1.5 top-1.5 rounded-full bg-sunken/85 p-1">
                            <Spinner className="h-3 w-3 text-accent-soft-fg" />
                          </span>
                        )}
                      </button>
                    </Tooltip>
                    <figcaption className="flex flex-wrap items-center justify-center gap-1.5 text-center text-[11px] text-muted">
                      <span>{t('dialogs.print.sheet')}{index + 1}</span>
                      {page.analysis.quality.isBlurry && (
                        <AlertTriangle className="h-3.5 w-3.5 text-warning-fg" aria-label={t("dialogs.docScanner.blurryShot")} />
                      )}
                      {!page.preview && !page.previewing && (
                        <span className="text-warning-fg">
                          {t('dialogs.docScanner.previewFailed')}</span>
                      )}
                    </figcaption>
                  </figure>
                ))}
              </div>
            </div>

            <footer className="flex shrink-0 flex-wrap items-center justify-end gap-2 border-t border-line px-5 py-3">
              <span className="mr-auto text-[11px] text-faint">
                {t('dialogs.docScanner.hotkeys')}</span>
              <Button variant="secondary" onClick={() => setPending(null)}>
                {t('dialogs.docScanner.backToEdit')}</Button>
              <Button
                variant="primary"
                autoFocus
                icon={
                  pending === 'images' ? (
                    <Images className="h-3.5 w-3.5" />
                  ) : pending === 'insert' ? (
                    <FileInput className="h-3.5 w-3.5" />
                  ) : (
                    <FileDown className="h-3.5 w-3.5" />
                  )
                }
                disabled={pages.some((page) => page.previewing)}
                onClick={confirmSave}
              >
                {pending === 'pdf'
                  ? t("dialogs.docScanner.confirmBuild")
                  : pending === 'images'
                    ? t("dialogs.docScanner.confirmSaveImages")
                    : t("dialogs.docScanner.confirmInsert")}
              </Button>
            </footer>
          </div>
        )}
      </div>

      {menu && <ContextMenu position={menu.position} actions={menu.actions} onClose={() => setMenu(null)} />}

      {scanOpen && (
        <ScanDialog
          onClose={() => setScanOpen(false)}
          onScanned={(files, scannedDpi) => {
            setScanOpen(false);
            void addSources(files, scannedDpi);
          }}
        />
      )}
    </div>
  );
}

  /**
 * Радиокнопка с подписью и пояснением.
 *
 * Живёт здесь, а не в общем наборе: во всём приложении выбор одного из
 * нескольких делается плитками (`Segmented`) или списком (`Select`), и только
 * цветовой режим сканера просит именно радиокнопок — вариантов четыре,
 * пояснение у каждого в строку, и все должны быть видны разом, без раскрытия.
 */
function Radio({
  name,
  checked,
  onChange,
  label,
  hint,
}: {
  name: string;
  checked: boolean;
  onChange: () => void;
  label: string;
  hint?: string;
}) {
  return (
    <label className="flex cursor-pointer items-start gap-2.5 rounded-lg px-1 py-1.5 transition-colors hover:bg-panel/50">
      <input
        type="radio"
        name={name}
        checked={checked}
        onChange={onChange}
        className="mt-0.5 h-4 w-4 shrink-0 cursor-pointer accent-accent-strong"
      />
      <span className="min-w-0 select-none">
        <span className="block text-sm text-primary">{label}</span>
        {hint && (
          <span className="block text-[11px] leading-snug text-muted">{hint}</span>
        )}
      </span>
    </label>
  );
}

/**
 * Кнопка действия над листом: значок, подпись и подсказка.
 *
 * Подпись `caption` — то, что видно сразу: без неё кнопка остаётся значком, а
 * по значку не угадать, что он делает. `label` идёт в подсказку по наведению
 * и в имя для программы чтения с экрана. Подсказка своя, общая: системная
 * всплывает мгновенно и выглядит чужой.
 */
function ToolbarButton({
  icon: Icon,
  label,
  caption,
  onClick,
  disabled,
  active,
  danger,
}: {
  icon: typeof RotateCw;
  label: string;
  caption?: string;
  onClick: () => void;
  disabled?: boolean;
  active?: boolean;
  danger?: boolean;
}) {
  return (
    <Tooltip label={label}>
      <button
        type="button"
        aria-label={label}
        onClick={onClick}
        disabled={disabled}
        className={clsx(
          'flex h-8 items-center justify-center gap-1.5 rounded-lg border transition-colors',
          caption ? 'px-2.5' : 'w-8',
          disabled
            ? 'cursor-not-allowed border-line text-disabled'
            : active
              ? 'border-accent-strong bg-accent-soft text-accent-soft-fg'
              : danger
                ? 'border-line bg-base text-secondary hover:border-danger-line hover:text-danger-fg'
                : 'border-line bg-base text-secondary hover:border-line-strong hover:text-primary',
        )}
      >
        <Icon className="h-4 w-4 shrink-0" />
        {caption && <span className="text-xs font-medium">{caption}</span>}
      </button>
    </Tooltip>
  );
}

/**
 * Строка «кто нашёл рамку» — и с какой уверенностью.
 *
 * Успешный поиск тоже подписан, хотя подпись и приглушена. Смысл не в том,
 * чтобы похвалиться, а в том, чтобы при неверной рамке сразу было видно,
 * **кто** ошибся: правят тогда то место, а не соседнее.
 */
function boundarySummary(boundary: BoundaryResult): { text: string; tone: string } {
  switch (boundary.source) {
    case 'algorithmic':
      return { text: translate("dialogs.docScanner.edgesByEdge"), tone: 'text-muted' };
    case 'neural':
      return {
        text: translate("dialogs.docScanner.edgesByAi", { score: Math.round(boundary.score * 100) }),
        tone: 'text-muted',
      };
    case 'content-fallback':
      return {
        text: translate("dialogs.docScanner.edgesByContent"),
        tone: 'text-warning-fg',
      };
    default:
      return {
        text: translate("dialogs.docScanner.edgesManual"),
        tone: 'text-warning-fg',
      };
  }
}

// ---------------------------------------------------------------------------
// Редактор границ
// ---------------------------------------------------------------------------

const CORNERS: (keyof Quad)[] = ['topLeft', 'topRight', 'bottomRight', 'bottomLeft'];

/**
 * Стороны рамки: каждая названа парой углов, которые её образуют.
 *
 * Ручка на середине стороны нужна там, где углы стоят верно, а край рамки
 * прошёл мимо края листа — обычное дело, когда лист чуть выгнут или тень
 * съела границу. Тащить два угла по очереди, следя, чтобы они уехали
 * одинаково, — работа кропотливая и бестолковая.
 */
const EDGES: Record<EdgeName, [keyof Quad, keyof Quad]> = {
  top: ['topLeft', 'topRight'],
  right: ['topRight', 'bottomRight'],
  bottom: ['bottomRight', 'bottomLeft'],
  left: ['bottomLeft', 'topLeft'],
};

type EdgeName = 'top' | 'right' | 'bottom' | 'left';

/** За что взялись мышью: за угол или за середину стороны. */
type Handle =
  | { kind: 'corner'; corner: keyof Quad }
  | { kind: 'edge'; edge: EdgeName };

function fullFrame(width: number, height: number): Quad {
  return {
    topLeft: { x: 0, y: 0 },
    topRight: { x: width, y: 0 },
    bottomRight: { x: width, y: height },
    bottomLeft: { x: 0, y: height },
  };
}

/** Во сколько раз лупа увеличивает окрестность угла. */
const LOUPE_ZOOM = 4;
/** Сторона окошка лупы в пикселях экрана. */
const LOUPE_SIZE = 116;

/**
 * Снимок с четырьмя перетаскиваемыми маркерами, зумом и лупой.
 *
 * ## Три системы координат
 *
 * Углы хранятся в координатах **оригинала** — в них работает ядро. Показывается
 * снимок, повёрнутый на выбранное число четвертей, и уже он масштабируется под
 * размер окна. Поэтому пересчёт двухступенчатый: оригинал → повёрнутый кадр →
 * экран, и обратно при перетаскивании. Матрицы здесь нет намеренно: четыре
 * случая поворота записываются явно и читаются без бумаги.
 *
 * ## Почему зум не трогает ядро
 *
 * Увеличенная копия снимка запрашивается **один раз** на страницу и дальше
 * живёт в браузере. Дёргать ядро на каждое движение мыши нельзя: на этом уже
 * обжигались — очередь запросов росла быстрее, чем разгребалась, и
 * предпросмотр не появлялся никогда.
 */
function CropEditor({
  page,
  onChange,
  onCommit,
  zoom,
  setZoom,
  pan,
  setPan,
  filtered,
  split,
  onSplit,
  onMenu,
}: {
  page: WorkingPage;
  onChange: (quad: Quad) => void;
  /**
   * Рамку отпустили: пора пересчитать предпросмотр.
   *
   * Угол приходит, когда тянули именно за угол, — его ещё и притягивают к
   * ближайшему краю листа. У стороны такого угла нет: её кладут туда, куда
   * положили, и остаётся только пересчёт.
   */
  onCommit: (corner?: keyof Quad) => void;
  /**
   * Увеличение приходит снаружи: показывает его строка состояния под кадром,
   * а меняют — и она, и щипок внутри самого кадра. Держать одно число в двух
   * местах нельзя, а поднимать строку состояния внутрь редактора — значит
   * тащить туда же список листов, к которому редактор отношения не имеет.
   */
  zoom: number;
  setZoom: Dispatch<SetStateAction<number>>;
  pan: { x: number; y: number };
  setPan: Dispatch<SetStateAction<{ x: number; y: number }>>;
  /** Кусок снимка с фильтром для шторки; `null` — шторки нет. */
  filtered: FilteredFrame | null;
  /** Где линия шторки — доля ширины кадра. */
  split: number;
  onSplit: (value: number) => void;
  onMenu: (event: ReactMouseEvent) => void;
}) {
   const { t } = useLang();
  const frameRef = useRef<HTMLDivElement>(null);
  const splitDrag = useRef(false);
  const [dragging, setDragging] = useState<Handle | null>(null);
  // Начало перетаскивания стороны: точка захвата и оба её угла на тот момент.
  // Без снимка «как было» сторона уползала бы рывками: каждое движение мыши
  // считалось бы от уже сдвинутых углов.
  const edgeFrom = useRef<{ x: number; y: number; a: ScanPoint; b: ScanPoint } | null>(null);
  const [frame, setFrame] = useState({ width: 0, height: 0 });
  const [detailed, setDetailed] = useState<string | null>(null);
  const panFrom = useRef<{ x: number; y: number; pan: { x: number; y: number } } | null>(null);

  const quarters = ((page.rotation % 4) + 4) % 4;
  const sideways = quarters % 2 === 1;
  const sourceWidth = sideways ? page.analysis.height : page.analysis.width;
  const sourceHeight = sideways ? page.analysis.width : page.analysis.height;

  // Увеличенная копия — только для активной страницы и только один раз.
  useEffect(() => {
    let cancelled = false;
    setDetailed(null);
    api
      .scanZoomImage(page.source, 2400)
      .then((data) => {
        if (!cancelled) setDetailed(data);
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
    };
  }, [page.source]);

  // Масштаб «вписать в окно» — база, поверх которой работает зум.
  useEffect(() => {
    const element = frameRef.current;
    if (!element) return;
    const measure = () =>
      setFrame({ width: element.clientWidth, height: element.clientHeight });
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, []);

  const base =
    frame.width > 0 && sourceWidth > 0
      ? Math.min(frame.width / sourceWidth, frame.height / sourceHeight)
      : 0;
  const scale = base * zoom;

  // Сброс зума при смене листа: увеличение, оставшееся от прошлого снимка,
  // на новом только сбивает.
  useEffect(() => {
    setZoom(1);
    setPan({ x: 0, y: 0 });
  }, [page.id, setPan, setZoom]);

  /** Оригинал → повёрнутый кадр. */
  const toFrame = useCallback(
    (point: ScanPoint) => {
      const { width: w, height: h } = page.analysis;
      switch (quarters) {
        case 1:
          return { x: h - point.y, y: point.x };
        case 2:
          return { x: w - point.x, y: h - point.y };
        case 3:
          return { x: point.y, y: w - point.x };
        default:
          return { x: point.x, y: point.y };
      }
    },
    [page.analysis, quarters],
  );

  /** Повёрнутый кадр → оригинал. */
  const fromFrame = useCallback(
    (point: ScanPoint) => {
      const { width: w, height: h } = page.analysis;
      switch (quarters) {
        case 1:
          return { x: point.y, y: h - point.x };
        case 2:
          return { x: w - point.x, y: h - point.y };
        case 3:
          return { x: w - point.y, y: point.x };
        default:
          return { x: point.x, y: point.y };
      }
    },
    [page.analysis, quarters],
  );

  const toScreen = useCallback(
    (point: ScanPoint) => {
      const framed = toFrame(point);
      return { x: framed.x * scale + pan.x, y: framed.y * scale + pan.y };
    },
    [pan.x, pan.y, scale, toFrame],
  );

  const polygon = useMemo(
    () =>
      CORNERS.map((corner) => {
        const point = toScreen(page.quad[corner]);
        return `${point.x},${point.y}`;
      }).join(' '),
    [page.quad, toScreen],
  );

  const handleMove = (event: ReactPointerEvent<HTMLDivElement>) => {
    const bounds = frameRef.current?.getBoundingClientRect();
    if (!bounds) return;

    if (panFrom.current) {
      const start = panFrom.current;
      setPan({
        x: start.pan.x + (event.clientX - start.x),
        y: start.pan.y + (event.clientY - start.y),
      });
      return;
    }

    if (!dragging || scale <= 0) return;
    const framed = {
      x: clamp((event.clientX - bounds.left - pan.x) / scale, 0, sourceWidth),
      y: clamp((event.clientY - bounds.top - pan.y) / scale, 0, sourceHeight),
    };

    if (dragging.kind === 'corner') {
      onChange({ ...page.quad, [dragging.corner]: fromFrame(framed) });
      return;
    }

    // Сторону двигаем **по нормали к ней самой**, а не следом за курсором.
    //
    // Вдоль себя сторона не двигается — это ничего не меняет, зато уводит
    // углы: край листа съезжал бы вбок, а лист терял бы кусок. Поэтому от
    // смещения мыши берём только перпендикулярную составляющую, и сторона
    // едет параллельно себе — ровно то, чего от такой ручки и ждут, когда
    // край листа немного не совпал с рамкой.
    const start = edgeFrom.current;
    if (!start) return;
    const [from, to] = EDGES[dragging.edge];
    const a = toFrame(start.a);
    const b = toFrame(start.b);
    const along = { x: b.x - a.x, y: b.y - a.y };
    const length = Math.hypot(along.x, along.y);
    if (length < 1) return;
    const normal = { x: -along.y / length, y: along.x / length };
    const move = { x: framed.x - start.x, y: framed.y - start.y };
    const shift = move.x * normal.x + move.y * normal.y;

    const place = (point: ScanPoint) => ({
      x: clamp(point.x + normal.x * shift, 0, sourceWidth),
      y: clamp(point.y + normal.y * shift, 0, sourceHeight),
    });
    onChange({
      ...page.quad,
      [from]: fromFrame(place(a)),
      [to]: fromFrame(place(b)),
    });
  };

  const finishDrag = () => {
    panFrom.current = null;
    edgeFrom.current = null;
    if (!dragging) return;
    const handle = dragging;
    setDragging(null);
    // Притягивать к краю имеет смысл только угол: у стороны «ближайшего края»
    // нет, её кладут туда, куда положили.
    onCommit(handle.kind === 'corner' ? handle.corner : undefined);
  };

  // Увеличение — только щипком и только по Ctrl. Обычную прокрутку не трогаем.
  //
  // Тачпад Windows шлёт в браузер одни и те же события `wheel`, и различает их
  // единственный признак: щипок приходит с `ctrlKey`, а панорамирование двумя
  // пальцами — без него. Здесь перехватывалось и то и другое, и получалось
  // худшее из возможного: провести двумя пальцами над редактором значило
  // увеличить снимок, а панель под курсором замирала — прокрутить её до
  // настроек и кнопок было нечем. Ровно это правило уже действует в
  // просмотрщике (`PageView`), и расходиться им незачем.
  //
  // Слушатель ставится вручную: React вешает `wheel` пассивно, и внутри
  // `onWheel` вызов `preventDefault` молча игнорируется.
  useEffect(() => {
    const element = frameRef.current;
    if (!element) return;
    const onWheel = (event: WheelEvent) => {
      if (!event.ctrlKey) return;
      // Щипок гасим обязательно: иначе WebView2 отмасштабирует всё окно.
      event.preventDefault();
      // Шаг щипка мельче шага колеса: жест непрерывный, и на 1,15 за событие
      // снимок прыгал бы от края до края за одно движение пальцев.
      const step = Math.exp(-event.deltaY / (event.deltaMode === 0 ? 180 : 3));
      setZoom((current) => clamp(current * step, 1, 8));
    };
    element.addEventListener('wheel', onWheel, { passive: false });
    return () => element.removeEventListener('wheel', onWheel);
  }, [setZoom]);

  const draggedPoint =
    dragging?.kind === 'corner' ? toScreen(page.quad[dragging.corner]) : null;

  // Шторка: линия в долях ширины кадра, на экране — от его левого края.
  const imageLeft = pan.x;
  const imageTop = pan.y;
  const imageWidth = sourceWidth * scale;
  const imageHeight = sourceHeight * scale;
  const splitX = imageLeft + split * imageWidth;
  const imageTransform = `translate(${
    pan.x + (sourceWidth - page.analysis.width) * scale * 0.5
  }px, ${pan.y + (sourceHeight - page.analysis.height) * scale * 0.5}px) rotate(${quarters * 90}deg)`;

  return (
    <div className="flex min-h-0 flex-1 flex-col p-3">
      <div
        ref={frameRef}
        onPointerMove={handleMove}
        onPointerUp={finishDrag}
        onPointerLeave={finishDrag}
        onPointerDown={(event) => {
          // Нажатие мимо маркеров двигает кадр — но только когда есть куда:
          // на невыросшем изображении это сбивало бы с толку.
          if (event.button !== 0 || zoom <= 1 || dragging) return;
          panFrom.current = { x: event.clientX, y: event.clientY, pan };
        }}
        onContextMenu={onMenu}
        className={clsx(
          // Кадр забирает всю высоту, какая осталась от шапки сверху и кнопок
          // снизу: чем он крупнее, тем точнее ставятся углы.
          'relative min-h-0 flex-1 select-none overflow-hidden rounded-lg bg-sunken',
          zoom > 1 ? 'cursor-grab' : 'cursor-default',
        )}
      >
        {scale > 0 && (
          <img
            src={detailed ?? page.analysis.previewDataUrl}
            alt={t("dialogs.docScanner.shotAlt")}
            draggable={false}
            style={{
              // Размер — исходный, без поворота: разворачивает картинку
              // браузер, и её собственная рамка остаётся прежней.
              width: page.analysis.width * scale,
              height: page.analysis.height * scale,
              // Снятие потолка ширины обязательно, и вот почему.
              //
              // Базовые стили Tailwind назначают всем картинкам
              // `max-width: 100%`. Пока увеличение единичное, картинка вписана
              // в рамку и потолок не срабатывает. Стоит нажать «увеличить» —
              // заданная ширина превышает ширину рамки, браузер обрезает её до
              // потолка, а заданная высота продолжает расти как ни в чём не
              // бывало. Пропорции разъезжаются тем сильнее, чем больше зум.
              //
              // Выглядит это как растянувшийся скан, а причина — в правиле,
              // которого в этом файле не видно. В лупе тот же потолок снят
              // с самого начала; здесь его забыли.
              maxWidth: 'none',
              maxHeight: 'none',
              // Поворот идёт вокруг центра, поэтому повёрнутая картинка
              // съезжает: на половину разницы сторон в каждую сторону. Сдвиг
              // возвращает её левый верхний угол на место.
              transform: imageTransform,
            }}
            className="absolute left-0 top-0 origin-center"
          />
        )}

        {/* Шторка «до / после»: слева от линии — с фильтром, справа —
            оригинал. Обрезка — в координатах экрана (`clip-path` на
            неповёрнутой обёртке), а сам кусок с фильтром лежит внутри
            повёрнутой так же, как снимок, — тогда при любом повороте он
            совпадает с оригиналом пиксель в пиксель. */}
        {scale > 0 && filtered && (
          <div
            className="pointer-events-none absolute inset-0"
            style={{ clipPath: `inset(0 ${Math.max(0, frame.width - splitX)}px 0 0)` }}
          >
            <div
              className="absolute left-0 top-0 origin-center"
              style={{
                width: page.analysis.width * scale,
                height: page.analysis.height * scale,
                transform: imageTransform,
              }}
            >
              <img
                src={filtered.dataUrl}
                alt={t("dialogs.docScanner.filteredAlt")}
                draggable={false}
                className="absolute"
                style={{
                  left: filtered.left * scale,
                  top: filtered.top * scale,
                  width: filtered.width * scale,
                  height: filtered.height * scale,
                  maxWidth: 'none',
                  maxHeight: 'none',
                }}
              />
            </div>
          </div>
        )}

        {scale > 0 && filtered && (
          <div
            className="absolute w-3 -translate-x-1/2 cursor-ew-resize"
            style={{ left: splitX, top: imageTop, height: imageHeight }}
            title={t("dialogs.docScanner.compareHint")}
            onPointerDown={(event) => {
              if (event.button !== 0) return;
              event.preventDefault();
              event.stopPropagation();
              event.currentTarget.setPointerCapture(event.pointerId);
              splitDrag.current = true;
            }}
            onPointerMove={(event) => {
              if (!splitDrag.current || imageWidth <= 0) return;
              event.stopPropagation();
              const bounds = frameRef.current?.getBoundingClientRect();
              if (!bounds) return;
              onSplit(clamp((event.clientX - bounds.left - imageLeft) / imageWidth, 0, 1));
            }}
            onPointerUp={(event) => {
              splitDrag.current = false;
              event.currentTarget.releasePointerCapture(event.pointerId);
            }}
          >
            <span className="absolute inset-y-0 left-1/2 -translate-x-1/2 border-l-2 border-dashed border-white/90 drop-shadow-[0_0_2px_rgba(0,0,0,0.9)]" />
            <span className="absolute left-1/2 top-1/2 flex h-7 w-7 -translate-x-1/2 -translate-y-1/2 items-center justify-center rounded-full border-2 border-white bg-base/90 text-[11px] font-bold text-primary shadow-lg">
              ◀▶
            </span>
            <span className="pointer-events-none absolute right-3 top-2 whitespace-nowrap rounded bg-sunken/80 px-1.5 py-0.5 text-[10px] text-primary">
              {t('dialogs.docScanner.withFilter')}</span>
            <span className="pointer-events-none absolute left-3 top-2 whitespace-nowrap rounded bg-sunken/80 px-1.5 py-0.5 text-[10px] text-primary">
              {t('dialogs.docScanner.original')}</span>
          </div>
        )}

        {scale > 0 && (
          <svg className="pointer-events-none absolute left-0 top-0 h-full w-full">
            <polygon
              points={polygon}
              fill="rgba(56,189,248,0.12)"
              stroke="rgb(56,189,248)"
              strokeWidth={2}
            />
          </svg>
        )}

        {scale > 0 &&
          CORNERS.map((corner) => {
            const point = toScreen(page.quad[corner]);
            return (
              <button
                key={corner}
                type="button"
                aria-label={t('dialogs.docScanner.corner', { corner: corner })}
                onPointerDown={(event) => {
                  event.preventDefault();
                  event.stopPropagation();
                  event.currentTarget.setPointerCapture(event.pointerId);
                  setDragging({ kind: 'corner', corner });
                }}
                onPointerUp={(event) => {
                  event.currentTarget.releasePointerCapture(event.pointerId);
                  finishDrag();
                }}
                style={{ left: point.x, top: point.y }}
                className={clsx(
                  'absolute -ml-3 -mt-3 h-6 w-6 cursor-grab rounded-full border-2 border-white',
                  'shadow-lg transition-transform active:cursor-grabbing',
                  dragging?.kind === 'corner' && dragging.corner === corner
                    ? 'scale-125 bg-accent'
                    : 'bg-accent hover:scale-110',
                )}
              />
            );
          })}

        {/* Ручки сторон — на середине каждой.
            Форма отличает их от углов не для красоты: угол тянут в любую
            сторону, а сторона едет только поперёк себя, и вытянутая поперёк
            палочка об этом говорит сама. */}
        {scale > 0 &&
          (Object.keys(EDGES) as EdgeName[]).map((edge) => {
            const [from, to] = EDGES[edge];
            const a = toScreen(page.quad[from]);
            const b = toScreen(page.quad[to]);
            const middle = { x: (a.x + b.x) / 2, y: (a.y + b.y) / 2 };
            // Палочку разворачиваем вдоль стороны — тогда она лежит на рамке,
            // а не торчит поперёк неё.
            const angle = (Math.atan2(b.y - a.y, b.x - a.x) * 180) / Math.PI;
            const active = dragging?.kind === 'edge' && dragging.edge === edge;
            return (
              <button
                key={edge}
                type="button"
                aria-label={t('dialogs.docScanner.edge', { edge: edge })}
                title={t("dialogs.docScanner.edgeHint")}
                onPointerDown={(event) => {
                  event.preventDefault();
                  event.stopPropagation();
                  event.currentTarget.setPointerCapture(event.pointerId);
                  const bounds = frameRef.current?.getBoundingClientRect();
                  if (!bounds || scale <= 0) return;
                  edgeFrom.current = {
                    x: (event.clientX - bounds.left - pan.x) / scale,
                    y: (event.clientY - bounds.top - pan.y) / scale,
                    a: page.quad[from],
                    b: page.quad[to],
                  };
                  setDragging({ kind: 'edge', edge });
                }}
                onPointerUp={(event) => {
                  event.currentTarget.releasePointerCapture(event.pointerId);
                  finishDrag();
                }}
                style={{
                  left: middle.x,
                  top: middle.y,
                  transform: `translate(-50%, -50%) rotate(${angle}deg)`,
                }}
                className={clsx(
                  'absolute h-2.5 w-9 rounded-full border-2 border-white shadow-lg',
                  'cursor-grab transition-colors active:cursor-grabbing',
                  active ? 'bg-accent' : 'bg-accent/90 hover:bg-accent',
                )}
              />
            );
          })}

        {/* Лупа: попасть пикселем в стык двух краёв мышью невозможно, а
            промах в полсантиметра на снимке 4000 точек — это десятки
            пикселей обрезки. Окошко уходит в противоположный угол, чтобы не
            закрывать собой то, что показывает. */}
        {dragging?.kind === 'corner' && draggedPoint && detailed && (
          <Loupe
            /* Точка нужна в координатах **оригинала**: увеличенная копия не
               повёрнута, и поворот применяется уже к содержимому окошка. */
            point={page.quad[dragging.corner]}
            image={detailed}
            width={page.analysis.width * scale * LOUPE_ZOOM}
            height={page.analysis.height * scale * LOUPE_ZOOM}
            quarters={quarters}
            corner={{
              right: draggedPoint.x < frame.width / 2,
              bottom: draggedPoint.y < frame.height / 2,
            }}
            scale={scale * LOUPE_ZOOM}
          />
        )}
      </div>

      <p className="mt-2 shrink-0 text-center text-[11px] text-faint">
        {t('dialogs.docScanner.gestureHint')}</p>
    </div>
  );
}

/**
 * Лупа над перетаскиваемым углом.
 *
 * Попасть мышью точно в стык двух краёв невозможно, а промах в полсантиметра
 * на снимке в четыре тысячи точек — это десятки пикселей обрезки. Окошко
 * показывает окрестность угла крупно и уходит в противоположный угол кадра,
 * чтобы не закрывать собой то, что показывает.
 *
 * Увеличенная копия снимка не повёрнута, поэтому поворот применяется здесь — и
 * не к окошку, а к его содержимому, вокруг самой точки под перекрестием. Так
 * перекрестие остаётся в середине при любом повороте.
 */
function Loupe({
  point,
  image,
  width,
  height,
  quarters,
  corner,
  scale,
}: {
  /** Угол в координатах оригинала. */
  point: ScanPoint;
  image: string;
  width: number;
  height: number;
  quarters: number;
  corner: { right: boolean; bottom: boolean };
  scale: number;
}) {
  const at = { x: point.x * scale, y: point.y * scale };

  return (
    <div
      style={{ width: LOUPE_SIZE, height: LOUPE_SIZE }}
      className={clsx(
        'pointer-events-none absolute z-10 overflow-hidden rounded-lg border-2 border-accent bg-sunken shadow-2xl',
        corner.right ? 'right-3' : 'left-3',
        corner.bottom ? 'bottom-3' : 'top-3',
      )}
    >
      <img
        src={image}
        alt=""
        draggable={false}
        style={{
          width,
          height,
          left: LOUPE_SIZE / 2 - at.x,
          top: LOUPE_SIZE / 2 - at.y,
          transformOrigin: `${at.x}px ${at.y}px`,
          transform: `rotate(${quarters * 90}deg)`,
          maxWidth: 'none',
        }}
        className="absolute"
      />
      {/* Перекрестие ровно в середине: под ним и лежит угол. */}
      <span className="absolute left-1/2 top-0 h-full w-px bg-accent/70" />
      <span className="absolute left-0 top-1/2 h-px w-full bg-accent/70" />
    </div>
  );
}

function clamp(value: number, min: number, max: number): number {
  return Math.min(Math.max(value, min), max);
}
