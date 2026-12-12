/**
 * Точка подключения инструментов.
 *
 * Соответствие «идентификатор из каталога → компонент» живёт в одном месте,
 * поэтому добавление инструмента сводится к записи в каталоге и строчке здесь.
 *
 * Здесь же живёт анимация шторки. Панель нельзя убирать из дерева в тот же
 * миг, когда её закрыли: колонка схлопывается рывком, и документ прыгает. Мы
 * дорисовываем закрытую панель, пока идёт переход, и только потом снимаем.
 */

import { useEffect } from 'react';

import { useStore } from '../app/store';
import { useView, type EditorAction } from '../app/view';
import { useSlide } from './ui';
import {
  MergeTool,
  PageSelectionTool,
  RotateTool,
  SplitTool,
} from './tools/OrganizeTools';
import { BlankPagesTool } from './tools/BlankPagesTool';
import { CompressTool, OcrTool, RepairTool } from './tools/OptimizeTools';
import {
  FromPdfTool,
  HtmlToPdfTool,
  ImagesToPdfTool,
  OfficeToPdfTool,
  PdfaTool,
} from './tools/ConvertTools';
import { BatesTool, CropTool, PageNumbersTool, WatermarkTool } from './tools/EditTools';
import {
  ProtectTool,
  RedactTool,
  ShredderTool,
  TransferTool,
  UnlockTool,
} from './tools/ProtectTools';
import { DiffTool, TablesTool } from './tools/DataTools';
import { BatchTool } from './tools/BatchTool';
import { AiManager } from './tools/AiManager';
import { DocumentScannerTool } from './tools/DocumentScannerTool';
import { SettingsPanel } from './tools/SettingsPanel';
import { SignatureModal } from './SignatureModal';
import { TranslateTool } from './tools/TranslateTool';

/** Сколько длится выезд и уезд шторки. Совпадает с `--duration-base` из
 *  `index.css`: шторка едет так же, как перекрашивается кнопка. */
const SLIDE_MS = 180;

/** Окна во весь экран: сканер, модели, настройки, подпись. */
const WINDOW_TOOLS = new Set(['scanner', 'models', 'settings', 'signature']);

export function ToolHost() {
  const { activeTool, setTool } = useStore();
  // Что рисуем: во время закрытия это ещё прошлый инструмент, а колонка
  // доезжает по шкале — так же, как левая полоса и «Свойства».
  const { shown, visible } = useSlide<string>(activeTool, SLIDE_MS);

  // Окно во весь экран уходит само: его гасит собственный `useExit` окна, и
  // ждать тут ещё `SLIDE_MS` — значит показать окно снова, уже без анимации.
  // Так и было: окно моделей мигало перед исчезновением.
  if (shown && WINDOW_TOOLS.has(shown) && shown !== activeTool) return null;

  if (!shown) return null;

  // Сканер — не шторка, а окно во весь экран, и в колонке сетки ему делать
  // нечего.
  //
  // Причина не в размашистости, а в раскладке: у него три колонки — лента
  // листов, кадр с углами и настройки, — и в 26rem они не помещаются никак.
  // Кадрирование по четырём углам вообще плохо живёт в узкой полосе: чем
  // мельче снимок, тем грубее ставятся углы, а от них зависит всё
  // выпрямление. Печать и сканирование по той же причине давно живут в
  // собственных окнах.
  //
  // Анимация выезда здесь не нужна и не запускается: окно появляется сразу,
  // как и положено окну.
  if (shown === 'scanner') {
    return <DocumentScannerTool onClose={() => setTool(null)} />;
  }

  // Менеджер моделей — тоже окно: слева категории, справа список с
  // характеристиками машины, и в шторку это не помещается.
  if (shown === 'models') {
    return <AiManager onClose={() => setTool(null)} />;
  }

  // Настройки — третье такое окно. Их много, и разложены они по разделам:
  // в шторке шириной 26rem помещается три поля, а до остальных не добраться.
  // Слева разделы, справа — то, что в них настраивается.
  if (shown === 'settings') {
    return <SettingsPanel onClose={() => setTool(null)} />;
  }

  // Подпись — окно поверх всего: рисовать подпись в панели справа неудобно,
  // места там мало, а лист должен быть видно сразу.
  if (shown === 'signature') {
    return <SignatureModal onClose={() => setTool(null)} />;
  }

  return (
    // Ширину анимируем через колонку сетки, а не через `width`: так не нужно
    // знать заранее, насколько широка панель, — а они разной ширины.
    // `minmax(0, …)` обязателен, иначе колонка упрётся в минимальную ширину
    // содержимого и никуда не схлопнется.
    <div
      className="grid shrink-0 transition-[grid-template-columns] duration-[var(--duration-base)] ease-[var(--ease-out)]"
      style={{ gridTemplateColumns: visible ? 'minmax(0, 1fr)' : 'minmax(0, 0fr)' }}
    >
      <div className="flex min-w-0 overflow-hidden">
        <ToolPanel id={shown} onClose={() => setTool(null)} />
      </div>
    </div>
  );
}

function ToolPanel({ id, onClose: close }: { id: string; onClose: () => void }) {
  switch (id) {
    // --- организация ---
    case 'merge':
      return <MergeTool onClose={close} />;
    case 'split':
      return <SplitTool onClose={close} />;
    case 'extract':
    // Старый идентификатор оставлен как псевдоним: на него могли ссылаться
    // сохранённые пресеты пакетной обработки и подсказки в справке.
    // falls through
    case 'to-images':
      return <PageSelectionTool onClose={close} action="extract" />;
    case 'delete-pages':
      return <PageSelectionTool onClose={close} action="delete" />;
    case 'rotate':
      return <RotateTool onClose={close} />;
    case 'blank-pages':
      return <BlankPagesTool onClose={close} />;

    // --- оптимизация ---
    case 'compress':
      return <CompressTool onClose={close} />;
    case 'repair':
      return <RepairTool onClose={close} />;
    case 'ocr':
      return <OcrTool onClose={close} />;
    case 'translate':
      return <TranslateTool onClose={close} />;

    // --- конвертация ---
    case 'images-to-pdf':
      return <ImagesToPdfTool onClose={close} />;
    case 'office-to-pdf':
      return <OfficeToPdfTool onClose={close} />;
    case 'html-to-pdf':
      return <HtmlToPdfTool onClose={close} />;
    case 'to-docx':
      return <FromPdfTool onClose={close} target="docx" />;
    case 'to-xlsx':
      return <FromPdfTool onClose={close} target="xlsx" />;
    case 'to-pptx':
      return <FromPdfTool onClose={close} target="pptx" />;
    case 'to-text':
      return <FromPdfTool onClose={close} target="text" />;
    case 'to-pdfa':
      return <PdfaTool onClose={close} />;

    // --- редактирование ---
    // Панели у редактора нет: из палитры он включается тем же режимом, что
    // кнопкой ленты, а шторка тут же закрывается.
    case 'edit-text':
      return <EditorSwitch action="replace" onDone={close} />;
    case 'edit-images':
      return <EditorSwitch action="image" onDone={close} />;
    // Прежний идентификатор «Аннотаций» — на случай сохранённых ссылок.
    case 'edit-annotations':
    case 'review':
      return <EditorSwitch action={null} onDone={close} />;
    // Режима QR-кодов панели нет: это рамка на листе, а не инструмент над
    // файлом. Из палитры он включается тем же режимом, что кнопкой ленты, а
    // шторка тут же закрывается.
    case 'qr-links':
      return <QrSwitch onDone={close} />;
    case 'watermark':
      return <WatermarkTool onClose={close} />;
    case 'page-numbers':
      return <PageNumbersTool onClose={close} />;
    case 'bates':
      return <BatesTool onClose={close} />;
    case 'crop':
      return <CropTool onClose={close} />;

    // --- защита ---
    case 'protect':
      return <ProtectTool onClose={close} />;
    case 'unlock':
      return <UnlockTool onClose={close} />;
    case 'redact':
      return <RedactTool onClose={close} />;
    case 'shredder':
      return <ShredderTool onClose={close} />;
    case 'transfer':
      return <TransferTool onClose={close} />;

    // --- данные ---
    case 'tables':
      return <TablesTool onClose={close} />;
    case 'diff':
      return <DiffTool onClose={close} />;

    // --- автоматизация и система ---
    case 'batch':
      return <BatchTool onClose={close} />;
    case 'settings':
      return <SettingsPanel onClose={close} />;

    default:
      return null;
  }
}

/**
 * Включает режим редактора и закрывает шторку: панели у редактора больше
 * нет, а палитра по Ctrl+K открывает инструменты одинаково — через
 * `setTool`. `null` — открыть окно рецензирования.
 */
function EditorSwitch({ action, onDone }: { action: EditorAction | null; onDone: () => void }) {
  const view = useView();
  useEffect(() => {
    if (action === null) view.setReviewOpen(true);
    else if (view.editorOnPage?.action !== action) view.toggleEditor(action);
    onDone();
    // Один раз при открытии: дальше режимом управляет лента.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  return null;
}

/**
 * Включает режим QR-кодов и закрывает шторку: у него нет панели, есть рамка
 * на листе. Дальше режимом управляет лента — там же и кнопка «Сохранить
 * ссылками».
 */
function QrSwitch({ onDone }: { onDone: () => void }) {
  const view = useView();
  useEffect(() => {
    view.setTool('qr');
    onDone();
    // Один раз при открытии: дальше режимом управляет лента.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  return null;
}
