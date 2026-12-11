/**
 * Окно печати: настройки слева, лист справа — как в Word.
 *
 * ## Почему своё, а не системное
 *
 * Раньше файл отдавался программе, назначенной для PDF, — и печатала она, со
 * своим диалогом и своими настройками. На машине, где для PDF назначен
 * браузер, вместо печати открывалась вкладка; выделенные в эскизах страницы и
 * выбранный диапазон до печати не доходили вовсе.
 *
 * Здесь всё своё: список принтеров даёт система, страницы рисует тот же
 * PDFium, что показывает их на экране, а лист собирает ядро. Поэтому
 * напечатанное совпадает с показанным — вместе с разметкой.
 *
 * Чего у нас нет — лотки по профилям, скобы, режимы конкретного аппарата, —
 * настраивается в окне самого драйвера («Свойства принтера…»). Его `DEVMODE`
 * окно носит целиком и отдаёт ядру основой задания. Системный диалог печати
 * Windows тоже есть, но печатает выбранное всё равно ядро.
 *
 * ## Механизм — как в Word
 *
 * Слева список настроек, каждая — строкой: значок, название сверху, текущее
 * значение под ним, справа стрелка. Нажатие открывает список вариантов,
 * выбор сразу виден в предпросмотре справа. Отдельной кнопки «Применить» нет
 * и не нужно: в Word всё применяется сразу же, а «Печать» — единственное
 * действие, которое вообще что-то меняет. Поэтому и здесь: настройки живут
 * до нажатия «Печать», а «Отмена» просто закрывает окно.
 *
 * ## Предпросмотр честный
 *
 * Лист рисуется в канвасе теми же правилами, по которым ядро раскладывает
 * страницы: та же сетка «N на листе», тот же разворот под ориентацию, то же
 * вписывание с сохранением пропорций, те же поля. Предпросмотр, живущий по
 * своим законам, хуже, чем его отсутствие: он обещает не то, что выйдет из
 * принтера.
 */

import {
  AlertTriangle,
  Check,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  Copy,
  FileText,
  Gauge,
  Inbox,
  Info,
  Layers,
  Maximize2,
  Package,
  Palette,
  Printer,
  Ruler,
  Scaling,
  SquareStack,
  Table2,
  X,
  ZoomIn,
  ZoomOut,
} from 'lucide-react';
import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';

import { t as translate } from '../lang/core';
import { useLang } from '../lang/react';

import * as api from '../api/client';
import { pageUrl } from '../api/pages';
import type {
  PaperInfo,
  PrintDuplex,
  PrintMargins,
  PrintOrientation,
  PrintReport,
  PrintScale,
  PrinterCapabilities,
  PrinterInfo,
  PrinterSetup,
} from '../api/types';
import { expandRange } from '../app/pagerange';
import { useStore } from '../app/store';
import { useSettings } from '../app/settings';
import { useView } from '../app/view';
import {
  MARGIN_PRESETS,
  MARGIN_PRESET_HINTS,
  MARGIN_PRESET_LABELS,
  cm,
  marginsOf,
  marginsSummary,
  type MarginPreset,
} from '../app/print';
import {
  Button,
  Dropdown,
  IconButton,
  NumberInput,
  Spinner,
  Switch,
  TextInput,
  pages,
  scopeToSpec,
  useExit,
  type DropdownOption,
  type PageScope,
} from './ui';

/** Разрешение страницы для предпросмотра: больше не нужно, лист небольшой. */
const PREVIEW_DPI = 96;

/**
 * Сколько бумаги не достаётся механике принтера.
 *
 * Точных чисел нет — их сообщает драйвер, и до печати мы их не знаем. Пять
 * миллиметров с каждой стороны — типичное значение: без них предпросмотр
 * обещал бы печать впритык к краю, чего не бывает.
 */
const HARDWARE_MARGIN_MM = 5;

/** Границы масштаба предпросмотра, в процентах от натуральной величины. */
const MIN_ZOOM = 25;
const MAX_ZOOM = 200;

/**
 * Время по-русски: миллисекунды или секунды.
 *
 * Разбивка по этапам читается только тогда, когда видно, где именно ушло
 * время: целые секунды на подъём принтера и доли на рисование говорят разное.
 */
function formatMs(ms: number): string {
  if (ms < 1000) return translate('ui.unit.ms', { undefined: ms });
  return translate('ui.unit.s', { undefined: (ms / 1000).toFixed(1).replace('.', ',') });
}

/** Лист по умолчанию, пока принтер не ответил, какой у него формат. */
const DEFAULT_PAPER: PaperInfo = {
  name: 'A4',
  widthMm: 210,
  heightMm: 297,
  landscape: false,
};

/**
 * Сетка «N страниц на листе». Повторяет `print::grid_for` в ядре.
 *
 * Две страницы ложатся вдоль длинной стороны, четыре — квадратом, дальше —
 * тот же набор, что и у Word: шесть, восемь и шестнадцать.
 */
function gridFor(perSheet: number, landscapeSheet: boolean): [number, number] {
  if (perSheet === 2) return landscapeSheet ? [2, 1] : [1, 2];
  if (perSheet === 4) return [2, 2];
  if (perSheet === 6) return landscapeSheet ? [3, 2] : [2, 3];
  if (perSheet === 8) return landscapeSheet ? [4, 2] : [2, 4];
  if (perSheet === 16) return [4, 4];
  return [1, 1];
}

/** Вписывание с сохранением пропорций. Повторяет `print::fit_into`. */
function fitInto(
  cell: { x: number; y: number; w: number; h: number },
  width: number,
  height: number,
) {
  if (width <= 0 || height <= 0) return cell;
  const scale = Math.min(cell.w / width, cell.h / height);
  const w = Math.max(1, width * scale);
  const h = Math.max(1, height * scale);
  return { x: cell.x + (cell.w - w) / 2, y: cell.y + (cell.h - h) / 2, w, h };
}

/**
 * Строка настройки — как в Word: значок, название, текущее значение и стрелка.
 *
 * Список вариантов открывается нажатием на всю строку, а не на стрелку:
 * целиться в шесть пикселей — это работа для мыши, а не для человека.
 */
function PrintChoice({
  icon,
  title,
  description,
  value,
  options,
  panel,
  keepOpenOn,
  onChange,
  disabled,
}: {
  icon: ReactNode;
  title: string;
  description?: string;
  value: string;
  options: DropdownOption<string>[];
  /** Содержимое под пунктами списка: поля, тумблер. */
  panel?: ReactNode;
  /** Пункт, после которого список не закрывается. */
  keepOpenOn?: (value: string) => boolean;
  onChange: (value: string) => void;
  disabled?: boolean;
}) {
  return (
    <Dropdown
      value={value}
      onChange={onChange}
      options={options}
      panel={panel}
      keepOpenOn={keepOpenOn}
      disabled={disabled}
      className="flex w-full items-center gap-3 rounded-xl border border-line-mid bg-base px-3 py-2.5 text-left transition-colors hover:border-line-strong hover:bg-panel disabled:cursor-not-allowed disabled:opacity-50"
    >
      <span className="flex h-9 w-9 shrink-0 items-center justify-center rounded-lg bg-accent-soft text-accent-soft-fg">
        {icon}
      </span>
      <span className="min-w-0 flex-1">
        <span className="block truncate text-[13px] font-medium text-primary">{title}</span>
        {description && (
          <span className="mt-0.5 block truncate text-[11px] text-muted">{description}</span>
        )}
      </span>
      <ChevronDown className="h-4 w-4 shrink-0 text-muted" />
    </Dropdown>
  );
}

/** Заголовок раздела настроек. */
function SectionTitle({ children, info }: { children: ReactNode; info?: ReactNode }) {
  return (
    <div className="flex items-center gap-2">
      <h3 className="text-[13px] font-semibold text-primary">{children}</h3>
      {info}
    </div>
  );
}

/**
 * Область листа, до которой дотягивается принтер, и наши поля поверх неё.
 *
 * Считает и рисунок предпросмотра, и рамка поверх него: если рамка считается
 * по другим правилам, она соврёт ровно тогда, когда человек больше всего
 * верит ей.
 *
 * `sheetW` и `sheetH` — размер листа на экране, `paperW` и `paperH` — его
 * размер в миллиметрах.
 */
function printableArea(
  sheetW: number,
  sheetH: number,
  paperW: number,
  margins: PrintMargins | null,
) {
  const mmToPx = sheetW / paperW;
  const hardware = HARDWARE_MARGIN_MM * mmToPx;
  const margin = margins ?? { top: 0, right: 0, bottom: 0, left: 0 };
  const x = hardware + margin.left * mmToPx;
  const y = hardware + margin.top * mmToPx;
  return {
    x,
    y,
    w: sheetW - x - (hardware + margin.right * mmToPx),
    h: sheetH - y - (hardware + margin.bottom * mmToPx),
    mmToPx,
  };
}

/**
 * Сколько миллиметров должно остаться на печать с другой стороны.
 *
 * Поля можно свести в ноль, но совсем пустой лист принтер не напечатает: там
 * нечем зажать бумагу. Меньше этого места мы не оставляем.
 */
const MIN_PRINT_MM = 10;

export function PrintDialog({ onClose }: { onClose: () => void }) {
   const { t } = useLang();
  const { active, notify, sourceOf } = useStore();
  const view = useView();
  // Умолчания печати — из настроек. Окно открывается с тем, что человек
  // выбрал заранее, и правит это прямо здесь, как и раньше.
  const { print, setPrint } = useSettings();
  // Родитель убирает окно сам, поэтому закрытие отложено: сначала гаснет
  // карточка, и только потом окно исчезает.
  const { closing, requestExit } = useExit();
  const close = useCallback(() => requestExit(onClose), [requestExit, onClose]);

  const [printers, setPrinters] = useState<PrinterInfo[] | null>(null);
  const [printer, setPrinter] = useState(print.printer);
  // Прогрет ли принтер: поднято ли с ним соединение заранее.
  const [warm, setWarm] = useState(false);
  const [paper, setPaper] = useState<PaperInfo>(DEFAULT_PAPER);
  const [copies, setCopies] = useState(print.copies);
  const [orientation, setOrientation] = useState<PrintOrientation>(print.orientation);
  const [scale, setScale] = useState<PrintScale>(print.scale);
  const [grayscale, setGrayscale] = useState(print.grayscale);
  const [duplex, setDuplex] = useState<PrintDuplex>(print.duplex);
  // Итог окна свойств принтера. Принадлежит одному принтеру и сбрасывается
  // вместе с ним: чужой `DEVMODE` ядро всё равно отвергнет.
  const [setup, setSetup] = useState<PrinterSetup | null>(null);
  const [propertiesOpen, setPropertiesOpen] = useState(false);
  const [perSheet, setPerSheet] = useState(print.pagesPerSheet);
  const [caps, setCaps] = useState<PrinterCapabilities | null>(null);
  const [paperCode, setPaperCode] = useState(0);
  const [bin, setBin] = useState(0);
  const [mediaType, setMediaType] = useState(0);
  const [dpi, setDpi] = useState(0);
  const [collate, setCollate] = useState(false);
  const [scope, setScope] = useState<PageScope>(() =>
    view.selection.length > 0 ? 'selected' : 'all',
  );
  const [custom, setCustom] = useState('');
  // Поля и масштаб в процентах — те же, что у Word.
  const [marginPreset, setMarginPreset] = useState<MarginPreset>(print.margins);
  // Цифры в списке «Параметры страницы» — те, что печатаются сейчас.
  //
  // Держать их отдельно от набора нельзя: остатки от прошлой печати (2/2/3/1,5
  // см) стояли в полях, пока набор был «Без полей», — и поля врали. Поэтому
  // свои значения лежат здесь же и всегда совпадают с выбранным набором; свой
  // набор появляется только когда человек правит цифру или тянет рамку.
  const [customMargins, setCustomMargins] = useState<PrintMargins>(() =>
    print.margins === 'custom'
      ? {
          top: print.marginTop,
          right: print.marginRight,
          bottom: print.marginBottom,
          left: print.marginLeft,
        }
      : { ...MARGIN_PRESETS[print.margins] },
  );
  const [scalePercent, setScalePercent] = useState(print.scalePercent);
  // «По размеру страницы»: страница занимает лист целиком. Это не число
  // страниц на листе, а отдельный режим, поэтому он живёт своей галочкой.
  const [fitToSheet, setFitToSheet] = useState(false);
  // Рамка на предпросмотре: видно, где именно ляжет текст, и границы её
  // можно тянуть мышью. Поля и рамка — одно и то же, показанное двумя
  // способами: цифрами и глазами.
  const [frameOn, setFrameOn] = useState(false);
  // Редко нужные настройки — под «Дополнительными»: их выбирают раз в год,
  // а места они занимают столько же, сколько нужные.
  const [advancedOpen, setAdvancedOpen] = useState(false);
  const [running, setRunning] = useState(false);
  const [sheet, setSheet] = useState(0);
  const [failure, setFailure] = useState<string | null>(null);
  // Масштаб предпросмотра. `null` — по размеру окна; число — задан человеком.
  const [zoom, setZoom] = useState<number | null>(null);
  const [box, setBox] = useState({ width: 0, height: 0 });

  const canvas = useRef<HTMLCanvasElement>(null);
  // Окно предпросмотра — обратной ссылкой: панель появляется не сразу.
  const [previewBox, setPreviewBox] = useState<HTMLDivElement | null>(null);
  // Отрисованные страницы держим здесь: предпросмотр перерисовывается на
  // каждое изменение настроек, а просить у ядра одну и ту же картинку по
  // десять раз незачем.
  const images = useRef(new Map<number, HTMLImageElement>());

  const total = active?.info?.pageCount ?? 0;
  const spec = scopeToSpec(scope, {
    currentPage: view.page,
    selection: view.selection,
    custom,
  });
  const targets = useMemo(() => expandRange(spec, total), [spec, total]);
  const sheets = Math.max(1, Math.ceil(targets.length / perSheet));
  // Поля, которые понимает ядро: набор или свои значения.
  const margins = useMemo(
    () => marginsOf(marginPreset, customMargins),
    [marginPreset, customMargins],
  );

  /**
   * Поле задано руками — значит, набор больше не главный.
   *
   * И «по размеру страницы» отменяется: тот режим обещал лист без полей,
   * а свои поля — это уже другое обещание.
   */
  const setMargin = (key: keyof PrintMargins, value: number) => {
    setCustomMargins((current) => ({
      ...current,
      [key]: Math.max(0, Math.min(200, value)),
    }));
    setMarginPreset('custom');
    setFitToSheet(false);
  };

  // --- Принтеры -------------------------------------------------------------

  // Принтер из настроек — на момент открытия окна. Дальше он уже не нужен:
  // список принтеров приходит один раз, и решение принимается по нему.
  const savedPrinter = useRef(print.printer);

  useEffect(() => {
    let cancelled = false;
    api
      .listPrinters()
      .then((list) => {
        if (cancelled) return;
        setPrinters(list);
        // Принтер из настроек — если он ещё есть в системе. Иначе — тот, что
        // Windows считает своим, иначе первый из списка.
        setPrinter(
          list.find((item) => item.name === savedPrinter.current)?.name ??
            list.find((item) => item.isDefault)?.name ??
            list[0]?.name ??
            '',
        );
      })
      .catch((error) => {
        if (!cancelled) setFailure(error instanceof Error ? error.message : String(error));
      });
    return () => {
      cancelled = true;
    };
  }, []);

  useEffect(() => {
    if (!printer) return;
    let cancelled = false;
    api
      .printerPaper(printer)
      .then((info) => {
        if (!cancelled) setPaper(info);
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
    };
  }, [printer]);

  // Возможности спрашиваем у драйвера при каждой смене принтера: набор
  // лотков, форматов и типов носителя у разных аппаратов разный, и
  // перенести выбор с одного на другой нельзя.
  useEffect(() => {
    if (!printer) return;
    let cancelled = false;
    setCaps(null);
    setSetup(null);
    api
      .printerCapabilities(printer)
      .then((found) => {
        if (cancelled) return;
        setCaps(found);
        // Ноль означает «как настроено у принтера» и остаётся выбором по
        // умолчанию: навязывать свой формат поверх настроек драйвера нельзя.
        setPaperCode(0);
        setBin(0);
        setMediaType(0);
        setDpi(0);
        setCollate(false);
        if (!found.hasDuplex) setDuplex('simplex');
      })
      .catch(() => {
        if (!cancelled) setCaps(null);
      });
    return () => {
      cancelled = true;
    };
  }, [printer]);

  // Прогрев принтера. Открытие контекста принтера на сети занимает десятки
  // секунд — `CreateDC` поднимает соединение с аппаратом. Без прогрева эти
  // секунды достаются человеку: он нажал «Печать» и ждёт. Здесь соединение
  // поднимается заранее, пока он смотрит на окно.
  //
  // Прогрев идёт в фоне и занимает десятки секунд, поэтому готовность
  // спрашиваем: как только принтер прогрет, вопросы прекращаются.
  useEffect(() => {
    if (!printer) return;
    let cancelled = false;
    let timer = 0;
    let attempts = 0;
    setWarm(false);
    api.warmUpPrinter(printer).catch(() => undefined);
    const check = () => {
      api
        .printerWarm(printer)
        .then((ready) => {
          if (cancelled) return;
          setWarm(ready);
          // Принтер недоступен — ждать бессмысленно: соединение не поднимется
          // никогда, а вопросы продолжались бы без нужды.
          attempts += 1;
          if (!ready && attempts < 60) timer = window.setTimeout(check, 1000);
        })
        .catch(() => undefined);
    };
    timer = window.setTimeout(check, 400);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [printer]);

  // --- Предпросмотр ---------------------------------------------------------

  const token = active?.pageToken ?? null;

  /** Картинка страницы: из памяти или у ядра. */
  const pageImage = useCallback(
    async (page: number): Promise<HTMLImageElement | null> => {
      const known = images.current.get(page);
      if (known) return known;
      if (!token) return null;
      try {
        // Картинка приезжает по адресу `pdfpage://`, а не base64-строкой через
        // IPC: лист предпросмотра рисуется на канве, и ей всё равно нужен
        // `HTMLImageElement` — пусть браузер и качает его сам.
        const element = new Image();
        await new Promise<void>((resolve, reject) => {
          element.onload = () => resolve();
          element.onerror = () => reject(new Error(t("dialogs.print.imageFailed")));
          element.src = pageUrl(token, page, PREVIEW_DPI);
        });
        images.current.set(page, element);
        return element;
      } catch {
        return null;
      }
    },
    [token, t],
  );

  // Смена документа — или правка «на месте» — обнуляет запас картинок: номера
  // страниц теперь чужие, да и пропуск другой.
  useEffect(() => {
    images.current.clear();
  }, [token]);

  useEffect(() => {
    if (sheet >= sheets) setSheet(0);
  }, [sheet, sheets]);

  // Лист: пропорции берём у бумаги принтера, разворот — у настройки.
  // Явный выбор сильнее: «авто» разворачивает не лист, а страницу на нём,
  // поэтому там остаётся то, что выставлено у принтера.
  const sheetLandscape =
    orientation === 'landscape'
      ? true
      : orientation === 'portrait'
        ? false
        : paper.landscape;
  const paperW = sheetLandscape
    ? Math.max(paper.widthMm, paper.heightMm)
    : Math.min(paper.widthMm, paper.heightMm);
  const paperH = sheetLandscape
    ? Math.min(paper.widthMm, paper.heightMm)
    : Math.max(paper.widthMm, paper.heightMm);

  // Размер окна предпросмотра — чтобы масштаб «по размеру» был настоящим.
  //
  // Ссылка здесь — обратная, а не обычная: пока панели нет на экране, смотреть
  // не на что, и обычная ссылка осталась бы пустой навсегда — эффект с пустым
  // списком зависимостей больше не повторится.
  useEffect(() => {
    if (!previewBox) return;
    const observer = new ResizeObserver((entries) => {
      const rect = entries[0]?.contentRect;
      if (rect) setBox({ width: rect.width, height: rect.height });
    });
    observer.observe(previewBox);
    return () => observer.disconnect();
  }, [previewBox]);

  // Натуральная величина листа: 96 точек на дюйм, как на экране.
  const naturalW = (paperW / 25.4) * PREVIEW_DPI;
  const naturalH = (paperH / 25.4) * PREVIEW_DPI;
  const fitZoom =
    box.width > 0 && box.height > 0
      ? Math.max(
          MIN_ZOOM,
          Math.min(
            ((box.width - 48) / naturalW) * 100,
            ((box.height - 48) / naturalH) * 100,
          ),
        )
      : 100;
  const effectiveZoom = Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, zoom ?? fitZoom));

  // Лист на экране и его область печати: ими живёт и рисунок, и рамка.
  const sheetW = naturalW * (effectiveZoom / 100);
  const sheetH = naturalH * (effectiveZoom / 100);
  const area = printableArea(sheetW, sheetH, paperW, margins);

  /**
   * Тянуть границу рамки — значит менять поле.
   *
   * Мышь задаёт границу в пикселях листа, а поле живёт в миллиметрах: пересчёт
   * идёт здесь же, иначе рамка и поле разошлись бы на половину миллиметра.
   */
  const dragEdge = (edge: 'top' | 'bottom' | 'left' | 'right') => (
    event: React.PointerEvent<HTMLSpanElement>,
  ) => {
    event.preventDefault();
    const handle = event.currentTarget;
    const surface = canvas.current;
    if (!surface) return;
    const sheet = surface.getBoundingClientRect();
    handle.setPointerCapture(event.pointerId);

    const move = (moveEvent: PointerEvent) => {
      const x = moveEvent.clientX - sheet.left;
      const y = moveEvent.clientY - sheet.top;
      // Поле от края бумаги; край печати — на 5 мм уже.
      const mm = (value: number) => value / area.mmToPx - HARDWARE_MARGIN_MM;
      const limit = (value: number, max: number) =>
        Math.max(0, Math.min(max, Math.round(value * 10) / 10));
      setCustomMargins((current) => {
        const next = { ...current };
        if (edge === 'top') next.top = limit(mm(y), paperH - MIN_PRINT_MM - current.bottom);
        if (edge === 'bottom')
          next.bottom = limit(mm(sheet.height - y), paperH - MIN_PRINT_MM - current.top);
        if (edge === 'left') next.left = limit(mm(x), paperW - MIN_PRINT_MM - current.right);
        if (edge === 'right')
          next.right = limit(mm(sheet.width - x), paperW - MIN_PRINT_MM - current.left);
        return next;
      });
      setMarginPreset('custom');
      setFitToSheet(false);
    };

    const up = () => {
      handle.releasePointerCapture(event.pointerId);
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
    };

    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
  };

  useEffect(() => {
    let cancelled = false;

    (async () => {
      const surface = canvas.current;
      if (!surface) return;
      const context = surface.getContext('2d');
      if (!context) return;

      const ratio = window.devicePixelRatio || 1;
      const factor = effectiveZoom / 100;
      const width = naturalW * factor;
      const height = naturalH * factor;
      surface.width = Math.round(width * ratio);
      surface.height = Math.round(height * ratio);
      surface.style.width = `${Math.round(width)}px`;
      surface.style.height = `${Math.round(height)}px`;
      context.setTransform(ratio, 0, 0, ratio, 0, 0);

      context.fillStyle = '#ffffff';
      context.fillRect(0, 0, width, height);

      // Миллиметры в пиксели листа.
      const mmToPx = width / paperW;

      // Область, до которой дотягивается принтер: бумага минус то, что не
      // достаётся механике. Наши поля ложатся уже внутрь неё.
      const area = printableArea(width, height, paperW, margins);

      const [cols, rows] = gridFor(perSheet, area.w > area.h);
      const slice = targets.slice(sheet * perSheet, sheet * perSheet + perSheet);

      for (const [index, page] of slice.entries()) {
        const image = await pageImage(page);
        if (cancelled) return;

        const column = index % cols;
        const row = Math.floor(index / cols);
        const cellW = area.w / cols;
        const cellH = area.h / rows;
        const gutter = perSheet > 1 ? Math.min(cellW, cellH) * 0.04 : 0;
        const cell = {
          x: area.x + column * cellW + gutter,
          y: area.y + row * cellH + gutter,
          w: cellW - gutter * 2,
          h: cellH - gutter * 2,
        };

        if (!image) {
          context.fillStyle = '#e5e5e5';
          context.fillRect(cell.x, cell.y, cell.w, cell.h);
          continue;
        }

        // «Авто» разворачивает страницу под ячейку — ровно то же делает ядро.
        const rotate =
          orientation === 'auto' && image.width > image.height !== cell.w > cell.h;
        const pageW = rotate ? image.height : image.width;
        const pageH = rotate ? image.width : image.height;
        // Физический размер страницы: картинка приехала в точках экрана.
        const mmW = (pageW * 25.4) / PREVIEW_DPI;
        const mmH = (pageH * 25.4) / PREVIEW_DPI;

        const place =
          scalePercent > 0
            ? {
                // Процент — от фактического размера, как в Word.
                x: cell.x + (cell.w - mmW * mmToPx * (scalePercent / 100)) / 2,
                y: cell.y + (cell.h - mmH * mmToPx * (scalePercent / 100)) / 2,
                w: mmW * mmToPx * (scalePercent / 100),
                h: mmH * mmToPx * (scalePercent / 100),
              }
            : scale === 'fit'
              ? fitInto(cell, pageW, pageH)
              : {
                  // Фактический размер: один к одному, что не влезло —
                  // обрежет принтер.
                  x: cell.x + (cell.w - mmW * mmToPx) / 2,
                  y: cell.y + (cell.h - mmH * mmToPx) / 2,
                  w: mmW * mmToPx,
                  h: mmH * mmToPx,
                };

        context.save();
        context.beginPath();
        context.rect(cell.x, cell.y, cell.w, cell.h);
        context.clip();
        if (grayscale) context.filter = 'grayscale(1)';
        if (rotate) {
          context.translate(place.x + place.w / 2, place.y + place.h / 2);
          context.rotate(Math.PI / 2);
          context.drawImage(image, -place.h / 2, -place.w / 2, place.h, place.w);
        } else {
          context.drawImage(image, place.x, place.y, place.w, place.h);
        }
        context.restore();
      }
    })();

    return () => {
      cancelled = true;
    };
  }, [
    targets,
    sheet,
    perSheet,
    orientation,
    scale,
    scalePercent,
    grayscale,
    paper,
    margins,
    pageImage,
    effectiveZoom,
    naturalW,
    naturalH,
    paperW,
    paperH,
  ]);

  // --- Печать ---------------------------------------------------------------

  /** Настройки задания так, как их видит окно сейчас. */
  const options = () => ({
    printer: printer || null,
    pages: spec || null,
    copies,
    orientation,
    scale,
    grayscale,
    duplex,
    pagesPerSheet: perSheet,
    margins,
    // Ноль — процент не задан: печатаем по `scale`.
    scalePercent: scalePercent > 0 ? scalePercent : null,
    // Ноль — «не трогать»: у драйвера уже выбрано своё, и подменять это
    // молча мы не станем.
    paper: paperCode || null,
    bin: bin || null,
    mediaType: mediaType || null,
    dpi: dpi || null,
    collate,
    deviceMode: setup?.deviceMode ?? null,
  });

  const reportDone = (report: PrintReport) => {
    const stages = report.stages;
    notify({
      kind: 'success',
      title: t('dialogs.print.sentTitle', { printer: report.printer }),
      detail:
        t('dialogs.print.sentCounts', { pages: report.pages, sheets: report.sheets }) +
        t('dialogs.print.sentTotal', { total: formatMs(report.ms), open: formatMs(stages.openMs) }) +
        t('dialogs.print.sentRender', { render: formatMs(stages.renderMs), spool: formatMs(stages.spoolMs) }) +
        (report.notes.length ? ` ${report.notes.join('. ')}` : ''),
    });
  };

  /**
   * Окно свойств принтера. Открывается с тем, что выбрано здесь, а принятое
   * в нём переносится обратно в наши поля — иначе они перебили бы его при
   * печати. Формат, лоток и носитель встают в «как в свойствах».
   */
  const openProperties = async () => {
    if (!printer || propertiesOpen) return;
    setPropertiesOpen(true);
    try {
      const accepted = await api.printerProperties(printer, options());
      if (!accepted) return;
      setSetup(accepted);
      setDuplex(accepted.duplex);
      setGrayscale(accepted.grayscale);
      setPaper(accepted.paper);
      setPaperCode(0);
      setBin(0);
      setMediaType(0);
      setDpi(0);
      // «Авто» листа не касается — ориентацию из свойств оно и так оставит.
      if (orientation !== 'auto') {
        setOrientation(accepted.paper.landscape ? 'landscape' : 'portrait');
      }
    } catch (error) {
      notify({
        kind: 'error',
        title: t("dialogs.print.propertiesFailed"),
        detail: error instanceof Error ? error.message : String(error),
      });
    } finally {
      setPropertiesOpen(false);
    }
  };

  const run = async () => {
    if (!active || running) return;
    setRunning(true);
    try {
      reportDone(await api.printDocument(sourceOf(active), options()));
      // Настройки запоминаем: в Word следующая печать открывается с теми же
      // полями и масштабом, и здесь — тоже.
      setPrint({
        printer,
        copies,
        orientation,
        scale,
        grayscale,
        duplex,
        pagesPerSheet: perSheet,
        margins: marginPreset,
        marginTop: customMargins.top,
        marginRight: customMargins.right,
        marginBottom: customMargins.bottom,
        marginLeft: customMargins.left,
        scalePercent,
      });
      onClose();
    } catch (error) {
      notify({
        kind: 'error',
        title: t("dialogs.print.failed"),
        detail: error instanceof Error ? error.message : String(error),
      });
    } finally {
      setRunning(false);
    }
  };

  /**
   * Стандартный диалог печати Windows. Выбирает принтер и настройки, а
   * печатает всё равно ядро: раньше здесь звали глагол `print` у файла, и
   * когда для PDF назначен сам marinPDF, печатать было некому.
   */
  const runSystem = async () => {
    if (!active || running) return;
    setRunning(true);
    try {
      const report = await api.printWithSystemDialog(sourceOf(active), total);
      // Отмена в системном диалоге — не повод закрывать наш.
      if (!report) return;
      reportDone(report);
      onClose();
    } catch (error) {
      notify({
        kind: 'error',
        title: t("dialogs.print.systemFailed"),
        detail: error instanceof Error ? error.message : String(error),
      });
    } finally {
      setRunning(false);
    }
  };

  // Escape закрывает окно — привычка, которая есть у всех.
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'Escape') close();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [close]);

  if (!active?.info) return null;

  const nothingToPrint = targets.length === 0;
  // После окна свойств «ничего не трогать» значит «как там выбрали».
  const asPrinter = setup ? t("dialogs.print.asInProperties") : t("dialogs.print.asInPrinter");
  const pageCount = active.info.pageCount;

  // --- Варианты строк --------------------------------------------------------

  const scopeOptions: DropdownOption<string>[] = [
    { value: 'all', label: t("dialogs.print.scope.all"), hint: t("dialogs.print.scope.allHint") },
    { value: 'current', label: t("dialogs.print.scope.current"), hint: t('viewer.pageNumber', { n: view.page }) },
    {
      value: 'selected',
      label: t("dialogs.print.scope.selection"),
      hint:
        view.selection.length > 0
          ? t('dialogs.print.scope.selectedCount', { count: view.selection.length })
          : t("dialogs.print.scope.nothingSelected"),
    },
    { value: 'custom', label: t("dialogs.print.scope.custom"), hint: t("dialogs.print.scope.customHint") },
  ];
  const scopeTitle =
    scopeOptions.find((item) => item.value === scope)?.label ?? t("dialogs.print.scope.all");

  const colorOptions: DropdownOption<string>[] = [
    { value: 'color', label: t("dialogs.print.color"), hint: t("dialogs.print.colorHint") },
    { value: 'gray', label: t("dialogs.print.gray"), hint: t("dialogs.print.grayHint") },
  ];
  const colorTitle = grayscale ? t("dialogs.print.gray") : t("dialogs.print.color");

  const duplexOptions: DropdownOption<string>[] = [
    { value: 'simplex', label: t("dialogs.print.duplex.simplex"), hint: t("dialogs.print.duplex.simplexHint") },
    { value: 'long-edge', label: t("dialogs.print.duplex.longEdge"), hint: t("dialogs.print.duplex.longEdgeHint") },
    { value: 'short-edge', label: t("dialogs.print.duplex.shortEdge"), hint: t("dialogs.print.duplex.shortEdgeHint") },
  ];
  const duplexTitle =
    duplexOptions.find((item) => item.value === duplex)?.label ?? t("dialogs.print.duplex.simplex");

  const collateOptions: DropdownOption<string>[] = [
    { value: 'pages', label: t("dialogs.print.order.pages"), hint: t("dialogs.print.order.pagesHint") },
    { value: 'copies', label: t("dialogs.print.order.copies"), hint: t("dialogs.print.order.copiesHint") },
  ];

  const orientationOptions: DropdownOption<string>[] = [
    { value: 'auto', label: t('common.auto'), hint: t("dialogs.print.orientation.autoHint") },
    { value: 'portrait', label: t("dialogs.print.orientation.portrait") },
    { value: 'landscape', label: t("dialogs.print.orientation.landscape") },
  ];
  const orientationTitle =
    orientationOptions.find((item) => item.value === orientation)?.label ?? t('common.auto');

  const paperOptions: DropdownOption<string>[] = [
    {
      value: '0',
      label: paper.name,
      hint: `${asPrinter} · ${cm(paper.widthMm)} × ${cm(paper.heightMm)}`,
    },
    ...(caps?.papers ?? []).map((item) => ({
      value: String(item.code),
      label: item.name,
      hint: item.sizeMm
        ? t('dialogs.print.paperSizeMm', { w: Math.round(item.sizeMm[0]), h: Math.round(item.sizeMm[1]) })
        : undefined,
    })),
  ];
  const chosenPaper = paperOptions.find((item) => item.value === String(paperCode));
  const paperTitle = chosenPaper?.label ?? asPrinter;
  const paperHint = chosenPaper?.hint;

  const marginOptions: DropdownOption<string>[] = [
    { value: 'none', label: t("dialogs.print.margins.none"), hint: t(MARGIN_PRESET_HINTS.none) },
    { value: 'normal', label: t("dialogs.print.margins.normal"), hint: t(MARGIN_PRESET_HINTS.normal) },
    { value: 'narrow', label: t("dialogs.print.margins.narrow"), hint: t(MARGIN_PRESET_HINTS.narrow) },
    { value: 'wide', label: t("dialogs.print.margins.wide"), hint: t(MARGIN_PRESET_HINTS.wide) },
    { value: 'custom', label: t("dialogs.print.margins.custom"), hint: t(MARGIN_PRESET_HINTS.custom) },
  ];
  const marginTitle = t(MARGIN_PRESET_LABELS[marginPreset]);

  const scaleOptions: DropdownOption<string>[] = [
    { value: 'fit', label: t("dialogs.print.scale.fit"), hint: t("dialogs.print.scale.fitHint") },
    {
      value: 'actual',
      label: t("dialogs.print.scale.actual"),
      hint: t("dialogs.print.scale.actualHint"),
    },
    ...(scalePercent > 0
      ? [{ value: 'percent', label: `${scalePercent} %`, hint: t("dialogs.print.scale.percentHint") }]
      : []),
  ];
  const scaleTitle =
    scalePercent > 0 ? `${scalePercent} %` : scale === 'fit' ? t("dialogs.print.scale.fit") : t("dialogs.print.scale.actual");

  const perSheetOptions: DropdownOption<string>[] = [
    { value: '1', label: t("dialogs.print.perSheet.one") },
    { value: '2', label: t("dialogs.print.perSheet.two"), hint: t("dialogs.print.perSheet.twoHint") },
    { value: '4', label: t("dialogs.print.perSheet.four"), hint: t("dialogs.print.perSheet.fourHint") },
    { value: '6', label: t("dialogs.print.perSheet.six"), hint: t("dialogs.print.perSheet.sixHint") },
    { value: '8', label: t("dialogs.print.perSheet.eight"), hint: t("dialogs.print.perSheet.eightHint") },
    { value: '16', label: t("dialogs.print.perSheet.sixteen"), hint: t("dialogs.print.perSheet.sixteenHint") },
    {
      value: 'fit',
      label: t("dialogs.print.fitToSheet"),
      hint: t("dialogs.print.fitToSheetHint"),
    },
  ];

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label={t('common.print')}
      className={`fixed inset-0 z-50 flex flex-col bg-base ${closing ? 'mp-anim-fade-out' : 'mp-anim-fade'}`}
    >
      {/* Шапка */}
      <header className="flex shrink-0 items-center gap-3 border-b border-line px-5 py-3">
        <h2 className="text-base font-semibold text-primary">{t('common.print')}</h2>
        <span className="min-w-0 truncate text-[11px] text-muted">
          {active.name} · {pageCount} {pageCount === 1 ? t("dialogs.print.page.one") : t("dialogs.print.page.other")}
        </span>
        <div className="ml-auto flex items-center gap-2">
          <Button onClick={close}>{t('common.cancel')}</Button>
          <IconButton icon={<X className="h-4 w-4" />} label={t('common.close')} onClick={close} />
        </div>
      </header>

      <div className="flex min-h-0 flex-1">
        {/* Настройки */}
        <aside className="flex w-[400px] shrink-0 flex-col overflow-y-auto border-r border-line p-5">
          {failure && (
            <p className="mb-4 flex items-start gap-2 rounded-lg border border-warning-line bg-warning-soft px-3 py-2 text-[11px] text-warning-fg">
              <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
              {t('dialogs.print.printerListFailed', { failure: failure })}
            </p>
          )}

          {/* Главное действие. Кнопка — обычная, а не плитка: она и так стоит
              первым, и крупной она только отнимает место у настроек. */}
          <button
            type="button"
            disabled={nothingToPrint || printers?.length === 0 || running}
            onClick={() => void run()}
            className="flex w-full items-center justify-center gap-2 rounded-lg border border-accent-line bg-accent-soft px-3.5 py-2 text-sm font-medium text-accent-soft-fg transition-colors hover:bg-accent-fill-hover hover:text-accent-fg disabled:cursor-not-allowed disabled:opacity-40"
          >
            <Printer className="h-4 w-4" />
            {running ? t("dialogs.print.running") : t('common.print')}
            {!running && !nothingToPrint && (
              <span className="text-xs font-normal opacity-80">
                · {sheets} {sheets === 1 ? t("dialogs.print.sheet.one") : t("dialogs.print.sheet.other")}
              </span>
            )}
          </button>

          <div className="mt-4 flex items-center gap-3">
            <span className="text-xs text-secondary">{t("dialogs.print.copiesLabel")}</span>
            <div className="w-24">
              <NumberInput value={copies} onChange={setCopies} min={1} max={99} />
            </div>
          </div>

          {/* Принтер */}
          <div className="mt-6 space-y-2">
            <SectionTitle
              info={
                <IconButton
                  icon={<Info className="h-3.5 w-3.5" />}
                  label={t("dialogs.print.systemPrinterHint")}
                  size="sm"
                />
              }
            >
              {t('settings.print.section.printer')}</SectionTitle>

            {printers === null ? (
              <div className="flex items-center gap-2 text-xs text-muted">
                <Spinner className="h-3.5 w-3.5" />
                {t('dialogs.print.searchingPrinters')}</div>
            ) : printers.length === 0 ? (
              <p className="text-[11px] leading-relaxed text-muted">
                {t('dialogs.print.noPrinters')}</p>
            ) : (
              <div className="space-y-1">
                {printers.map((item) => (
                  <button
                    key={item.name}
                    type="button"
                    onClick={() => setPrinter(item.name)}
                    className={`flex w-full items-center gap-2.5 rounded-lg border px-2.5 py-2 text-left transition-colors ${
                      item.name === printer
                        ? 'border-accent-line bg-accent-soft'
                        : 'border-transparent hover:bg-panel'
                    }`}
                  >
                    <Printer className="h-4 w-4 shrink-0 text-muted" />
                    <span className="min-w-0 flex-1 truncate text-xs text-primary">
                      {item.name}
                    </span>
                    {item.isDefault && (
                      <Check className="h-3.5 w-3.5 shrink-0 text-success-fg" />
                    )}
                  </button>
                ))}
              </div>
            )}

            {warm && (
              <p className="flex items-center gap-1.5 text-[11px] text-success-fg">
                <Check className="h-3 w-3" />
                {t('dialogs.print.warmed')}</p>
            )}

            {printers && printers.length > 0 && (
              <button
                type="button"
                disabled={!printer || running}
                onClick={() => void openProperties()}
                className="text-[11px] text-accent-soft-fg underline-offset-2 transition-colors hover:underline disabled:opacity-40"
              >
                {t('dialogs.print.properties')}</button>
            )}
          </div>

          {/* Параметры */}
          <div className="mt-6 space-y-2">
            <SectionTitle>{t("dialogs.print.parameters")}</SectionTitle>

            <PrintChoice
              icon={<FileText className="h-4 w-4" />}
              title={scopeTitle}
              description={scopeOptions.find((item) => item.value === scope)?.hint}
              value={scope}
              options={scopeOptions}
              onChange={(value) => setScope(value as PageScope)}
            />
            {scope === 'custom' && (
              <TextInput
                value={custom}
                onChange={setCustom}
                placeholder={t("dialogs.print.rangePlaceholder")}
                monospace
              />
            )}

            <PrintChoice
              icon={<Palette className="h-4 w-4" />}
              title={colorTitle}
              description={
                caps && !caps.isColour
                  ? t("dialogs.print.driverSaysMono")
                  : undefined
              }
              value={grayscale ? 'gray' : 'color'}
              options={colorOptions}
              onChange={(value) => setGrayscale(value === 'gray')}
            />

            <PrintChoice
              icon={<Copy className="h-4 w-4" />}
              title={duplexTitle}
              description={
                caps === null
                  ? t("dialogs.print.colourUnknown")
                  : caps.hasDuplex
                    ? t("dialogs.print.colourSupported")
                    : t("dialogs.print.duplexUnknown")
              }
              value={duplex}
              options={duplexOptions}
              onChange={(value) => setDuplex(value as PrintDuplex)}
            />

            <PrintChoice
              icon={<SquareStack className="h-4 w-4" />}
              title={orientationTitle}
              value={orientation}
              options={orientationOptions}
              onChange={(value) => setOrientation(value as PrintOrientation)}
            />

            <PrintChoice
              icon={<FileText className="h-4 w-4" />}
              title={paperTitle}
              description={paperHint}
              value={String(paperCode)}
              options={paperOptions}
              onChange={(value) => setPaperCode(Number(value))}
              disabled={!caps || caps.papers.length === 0}
            />

            {/* Поля и параметры страницы — одна строка.
                Набор («Без полей», «Обычные», «Узкие»…) и свои значения в
                миллиметрах задают одно и то же, поэтому и лежат в одном
                списке: под пунктами — цифры и рамка на предпросмотре. */}
            <PrintChoice
              icon={<Ruler className="h-4 w-4" />}
              title={t("dialogs.print.marginsTitle")}
              description={`${marginTitle} · ${marginsSummary(margins)}`}
              value={marginPreset}
              options={marginOptions}
              // «Настраиваемые» не закрывают список: под ним сразу появляются
              // поля, а закрыть список — значит спрятать то, что выбрали.
              keepOpenOn={(value) => value === 'custom'}
              onChange={(value) => {
                const preset = value as MarginPreset;
                setMarginPreset(preset);
                // Цифры в списке следуют за набором: выбрали «Узкие» — там
                // 1,27 см, а не остатки от прошлой печати.
                if (preset !== 'custom') setCustomMargins({ ...MARGIN_PRESETS[preset] });
                // Поля, заданные руками, отменяют «по размеру страницы»:
                // режим обещал лист без полей.
                setFitToSheet(false);
              }}
              panel={
                <div className="w-[248px]">
                  {/* Цифры — только для своих полей. У готового набора они
                      записаны в самом наборе, и показывать их рядом с ним
                      значило бы предлагать править чужое. */}
                  {marginPreset === 'custom' && (
                    <>
                      <p className="mb-2 text-[10px] font-semibold uppercase tracking-wider text-muted">
                        {t('dialogs.print.marginsMm')}</p>
                      <div className="grid grid-cols-2 gap-2">
                        {(
                          [
                            { key: 'top', label: t("dialogs.print.margin.top") },
                            { key: 'bottom', label: t("dialogs.print.margin.bottom") },
                            { key: 'left', label: t("dialogs.print.margin.left") },
                            { key: 'right', label: t("dialogs.print.margin.right") },
                          ] as { key: keyof PrintMargins; label: string }[]
                        ).map((field) => (
                          <label key={field.key} className="flex flex-col gap-1">
                            <span className="text-[11px] text-secondary">{field.label}</span>
                            <NumberInput
                              value={customMargins[field.key]}
                              onChange={(value) => setMargin(field.key, value)}
                              min={0}
                              max={200}
                              step={1}
                            />
                          </label>
                        ))}
                      </div>
                    </>
                  )}
                  <div
                    className={
                      marginPreset === 'custom'
                        ? 'mt-3 border-t border-line pt-2.5'
                        : 'pt-0'
                    }
                  >
                    <Switch
                      checked={frameOn}
                      onChange={setFrameOn}
                      label={t("dialogs.print.previewFrame")}
                      hint={t("dialogs.print.previewFrameHint")}
                    />
                  </div>
                  <p className="mt-2 text-[11px] leading-relaxed text-muted">
                    {t('dialogs.print.marginsHint')}</p>
                </div>
              }
            />

            <PrintChoice
              icon={<Scaling className="h-4 w-4" />}
              title={scaleTitle}
              description={
                scalePercent > 0
                  ? t("dialogs.print.percentOfPage")
                  : scale === 'fit'
                    ? t("dialogs.print.scale.fitHint")
                    : t("dialogs.print.scale.actualHint")
              }
              value={scalePercent > 0 ? 'percent' : scale}
              options={scaleOptions}
              onChange={(value) => {
                if (value === 'percent') {
                  setScalePercent(scalePercent > 0 ? scalePercent : 100);
                  setFitToSheet(false);
                  return;
                }
                setScalePercent(0);
                setScale(value as PrintScale);
                setFitToSheet(false);
              }}
            />
            {scalePercent > 0 && (
              <div className="flex items-center gap-3 px-1">
                <span className="text-[11px] text-secondary">{t("dialogs.print.scalePercent")}</span>
                <div className="w-24">
                  <NumberInput
                    value={scalePercent}
                    onChange={(value) =>
                      setScalePercent(Math.max(10, Math.min(400, Math.round(value))))
                    }
                    min={10}
                    max={400}
                    step={5}
                  />
                </div>
              </div>
            )}

            <PrintChoice
              icon={<Table2 className="h-4 w-4" />}
              title={
                fitToSheet
                  ? t("dialogs.print.byPageSize")
                  : t('dialogs.print.perSheet.suffix', { undefined: pages(perSheet) })
              }
              description={
                fitToSheet ? t("dialogs.print.fitToSheetHint") : undefined
              }
              value={fitToSheet ? 'fit' : String(perSheet)}
              options={perSheetOptions}
              onChange={(value) => {
                if (value === 'fit') {
                  // Страница занимает лист целиком: одна на лист, вписана, без
                  // полей — как в Word.
                  setFitToSheet(true);
                  setPerSheet(1);
                  setScale('fit');
                  setScalePercent(0);
                  setMarginPreset('none');
                  setCustomMargins({ ...MARGIN_PRESETS.none });
                  return;
                }
                setFitToSheet(false);
                setPerSheet(Number(value));
              }}
            />

            {/* Редкое. В Word оно тоже спрятано: порядок копий, лоток и
                носитель нужны раз в месяц, а до них — два листа лишней
                возни перед каждым первым листом. */}
            <div className="pt-1">
              <button
                type="button"
                onClick={() => setAdvancedOpen((open) => !open)}
                aria-expanded={advancedOpen}
                className="flex w-full items-center gap-2 rounded-lg px-3 py-2 text-[12px] font-medium text-secondary transition-colors hover:bg-panel hover:text-primary"
              >
                <ChevronDown
                  className={`h-4 w-4 shrink-0 transition-transform ${advancedOpen ? '' : '-rotate-90'}`}
                />
                {t('dialogs.print.advanced')}<span className="ml-auto text-[11px] font-normal text-muted">
                  {advancedOpen ? t("dialogs.print.collapse") : t("dialogs.print.expand")}
                </span>
              </button>

              {advancedOpen && (
                <div className="mt-2 space-y-2">
                  <PrintChoice
                    icon={<Layers className="h-4 w-4" />}
                    title={collate ? t("dialogs.print.collateTitle") : t("dialogs.print.orderTitle")}
                    description={
                      collate ? t("dialogs.print.collateExample") : t("dialogs.print.collateHint")
                    }
                    value={collate ? 'copies' : 'pages'}
                    options={collateOptions}
                    onChange={(value) => setCollate(value === 'copies')}
                    disabled={copies < 2 || (caps !== null && !caps.hasCollate)}
                  />

                  {/* Всё, что назвал драйвер. Показываем только то, у чего есть
                      хотя бы один вариант: пустой список в интерфейсе — это
                      обещание, которого аппарат не давал. */}
                  {caps && caps.bins.length > 0 && (
                    <PrintChoice
                      icon={<Inbox className="h-4 w-4" />}
                      title={binName(caps, bin)}
                      description={t("dialogs.print.binsDescription")}
                      value={String(bin)}
                      options={[
                        { value: '0', label: asPrinter },
                        ...caps.bins.map((item) => ({
                          value: String(item.code),
                          label: item.name,
                        })),
                      ]}
                      onChange={(value) => setBin(Number(value))}
                    />
                  )}

                  {caps && caps.mediaTypes.length > 0 && (
                    <PrintChoice
                      icon={<Package className="h-4 w-4" />}
                      title={mediaName(caps, mediaType)}
                      description={t("dialogs.print.mediaDescription")}
                      value={String(mediaType)}
                      options={[
                        { value: '0', label: asPrinter },
                        ...caps.mediaTypes.map((item) => ({
                          value: String(item.code),
                          label: item.name,
                        })),
                      ]}
                      onChange={(value) => setMediaType(Number(value))}
                    />
                  )}

                  {caps && caps.resolutions.length > 0 && (
                    <PrintChoice
                      icon={<Gauge className="h-4 w-4" />}
                      title={dpiName(caps, dpi)}
                      description={t("dialogs.print.dpiDescription")}
                      value={String(dpi)}
                      options={[
                        { value: '0', label: asPrinter },
                        ...caps.resolutions.map(([x, y]) => ({
                          value: String(x),
                          label: x === y ? `${x} dpi` : `${x}×${y} dpi`,
                        })),
                      ]}
                      onChange={(value) => setDpi(Number(value))}
                    />
                  )}
                </div>
              )}
            </div>

            {caps?.notes.map((note) => (
              <p key={note} className="pt-1 text-[11px] leading-relaxed text-muted">
                {note}
              </p>
            ))}

            {caps && caps.maxCopies > 1 && copies > caps.maxCopies && (
              <p className="text-[11px] leading-relaxed text-warning-fg">
                {t('dialogs.print.maxCopies', { max: caps.maxCopies })}</p>
            )}
          </div>

          <button
            type="button"
            disabled={running}
            onClick={() => void runSystem()}
            className="mt-auto pt-6 text-left text-[11px] text-muted underline-offset-2 transition-colors hover:text-secondary hover:underline disabled:opacity-40"
          >
            {t('dialogs.print.systemDialog')}</button>
        </aside>

        {/* Предпросмотр */}
        <section className="flex min-w-0 flex-1 flex-col bg-sunken/50">
          <div
            ref={setPreviewBox}
            className="min-h-0 flex-1 overflow-auto p-6"
          >
            {/* Лист по центру, но не выше края: когда он больше окна, его
                верх должен быть доступен прокруткой. */}
            <div className="relative mx-auto my-auto w-fit">
              <canvas ref={canvas} className="rounded shadow-2xl shadow-black/50" />

              {/* Рамка: границы того, что напечатается. Всё за ней —
                  поля, которые принтер не достанет. Края тянутся мышью. */}
              {frameOn && (
                <div className="pointer-events-none absolute inset-0">
                  <div
                    className="absolute rounded-[2px] border"
                    style={{
                      left: area.x,
                      top: area.y,
                      width: Math.max(0, area.w),
                      height: Math.max(0, area.h),
                      borderColor: 'var(--accent)',
                      // Всё вне рамки — то, что не напечатается.
                      boxShadow: '0 0 0 9999px rgba(13, 13, 15, 0.55)',
                    }}
                  >
                    <span
                      className="pointer-events-auto absolute -top-1.5 left-0 h-3 w-full cursor-ns-resize"
                      onPointerDown={dragEdge('top')}
                    />
                    <span
                      className="pointer-events-auto absolute -bottom-1.5 left-0 h-3 w-full cursor-ns-resize"
                      onPointerDown={dragEdge('bottom')}
                    />
                    <span
                      className="pointer-events-auto absolute -left-1.5 top-0 h-full w-3 cursor-ew-resize"
                      onPointerDown={dragEdge('left')}
                    />
                    <span
                      className="pointer-events-auto absolute -right-1.5 top-0 h-full w-3 cursor-ew-resize"
                      onPointerDown={dragEdge('right')}
                    />
                  </div>
                </div>
              )}
            </div>
          </div>

          <footer className="flex shrink-0 flex-wrap items-center justify-between gap-4 border-t border-line px-5 py-2.5">
            <div className="flex items-center gap-2">
              <IconButton
                icon={<ChevronLeft className="h-4 w-4" />}
                label={t("dialogs.print.prevSheet")}
                size="sm"
                disabled={sheet === 0}
                onClick={() => setSheet((value) => Math.max(0, value - 1))}
              />
              <span className="tabular-nums text-xs text-secondary">
                {t('dialogs.print.sheet')}{sheet + 1} {t('dialogs.print.ofSheets', { sheets: sheets })}
              </span>
              <IconButton
                icon={<ChevronRight className="h-4 w-4" />}
                label={t("dialogs.print.nextSheet")}
                size="sm"
                disabled={sheet >= sheets - 1}
                onClick={() => setSheet((value) => Math.min(sheets - 1, value + 1))}
              />
            </div>

            <div className="flex items-center gap-2">
              <IconButton
                icon={<ZoomOut className="h-4 w-4" />}
                label={t("dialogs.print.zoomOut")}
                size="sm"
                onClick={() => setZoom(Math.max(MIN_ZOOM, effectiveZoom - 10))}
              />
              <input
                type="range"
                min={MIN_ZOOM}
                max={MAX_ZOOM}
                step={1}
                value={Math.round(effectiveZoom)}
                onChange={(event) => setZoom(Number(event.target.value))}
                aria-label={t("dialogs.print.previewZoom")}
                className="h-1 w-28 cursor-pointer appearance-none rounded-full bg-panel accent-accent"
              />
              <IconButton
                icon={<ZoomIn className="h-4 w-4" />}
                label={t("dialogs.print.zoomIn")}
                size="sm"
                onClick={() => setZoom(Math.min(MAX_ZOOM, effectiveZoom + 10))}
              />
              <span className="w-12 text-right text-xs tabular-nums text-secondary">
                {Math.round(effectiveZoom)} %
              </span>
              <Button
                icon={<Maximize2 className="h-3.5 w-3.5" />}
                title={t("dialogs.print.fitWindow")}
                onClick={() => setZoom(null)}
              >
                {t('dialogs.print.fit')}</Button>
            </div>
          </footer>
        </section>
      </div>
    </div>
  );
}

/** Название лотка, выбранного у принтера, или «как у принтера». */
function binName(caps: PrinterCapabilities, bin: number): string {
  if (!bin) return translate("dialogs.print.binDefault");
  return caps.bins.find((item) => item.code === bin)?.name ?? translate("dialogs.print.bin");
}

/** Название носителя, выбранного у принтера, или «как у принтера». */
function mediaName(caps: PrinterCapabilities, code: number): string {
  if (!code) return translate("dialogs.print.mediaDefault");
  return caps.mediaTypes.find((item) => item.code === code)?.name ?? translate("dialogs.print.media");
}

/** Разрешение печати, выбранное у принтера, или «как у принтера». */
function dpiName(caps: PrinterCapabilities, dpi: number): string {
  if (!dpi) return translate("dialogs.print.dpiDefault");
  const found = caps.resolutions.find(([x]) => x === dpi);
  if (!found) return translate("dialogs.print.dpiName");
  return found[0] === found[1] ? `${found[0]} dpi` : `${found[0]}×${found[1]} dpi`;
}
