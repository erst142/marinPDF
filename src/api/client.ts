/**
 * Клиент ядра: единственное место, где интерфейс вызывает Rust.
 *
 * Каждая команда обёрнута в типизированную функцию — компилятор ловит
 * несовпадение имён и параметров сразу, а не в рантайме при клике по кнопке.
 *
 * Ошибки из ядра приходят объектом `{ code, message }`. Здесь они превращаются
 * в исключение `CoreFailure`, у которого есть и человеческий текст, и код: по
 * коду интерфейс отличает «нужен пароль» от «файл битый» и показывает нужное
 * окно вместо общего сообщения об ошибке.
 */

import type {
  AiCapability,
  AiDownloadProgress,
  AiStorageChange,
  AiEndpointCheck,
  AiEndpointInput,
  AiEndpointPublic,
  AiDiscoveredServer,
  AiManagerView,
  AiSettings,
  AppEnvironment,
  UpdateInfo,
  SystemTheme,
  BatchAnswer,
  BatchJob,
  BatchProgress,
  BatchQuestion,
  BatchReport,
  BlankOptions,
  BlankPageInfo,
  BatesOptions,
  BatesReport,
  BoxRect,
  CompressOptions,
  CompressReport,
  SizeForecast,
  TargetCompressOptions,
  TargetCompressReport,
  CoreError,
  AutoCropOptions,
  ContentBox,
  CropOptions,
  PaperInfo,
  PrinterCapabilities,
  PrinterSetup,
  PrinterInfo,
  PrintOptions,
  PrintReport,
  ScanOrientation,
  ScanProgress,
  ScanReport,
  ScanRequest,
  ScannerBackend,
  ScannerCapabilities,
  ShareOutcome,
  DetectMode,
  DocumentTranslationOptions,
  DocumentTranslationReport,
  DiffOptions,
  DiffReport,
  DocumentInfo,
  ExtractedTable,
  FileStat,
  FormFieldDto,
  FormFieldInfo,
  FormValue,
  GlossaryEntry,
  HeadingBox,
  HtmlToPdfOptions,
  ImagesToPdfOptions,
  MergeOptions,
  MarkupPayload,
  MarkupMark,
  LineEdit,
  LineEditReport,
  TextReplace,
  TextReplaceReport,
  ExtractReport,
  FilteredFrame,
  ImageExtraction,
  ImageInsertion,
  ImageRemoval,
  InsertReport,
  OcrJobProgress,
  OpProgress,
  RemoveReport,
  ConvertProgress,
  ImageTransform,
  BookExternalFetched,
  BookExternalResource,
  BookCacheInfo,
  OpenedPdf,
  ReviewClear,
  ReviewClearReport,
  ReviewEdit,
  ReviewMark,
  ReviewRemoval,
  ReviewReply,
  ReviewReport,
  ReviewStateChange,
  ReviewThread,
  ScanFilter,
  Quad,
  LinkTarget,
  MarkupRect,
  QrCodeHit,
  QrLinkItem,
  SystemFontFamily,
  AutolinkReport,
  MarkupReport,
  AnnotationReport,
  AnnotationSet,
  ContentReport,
  FlowReport,
  LayoutModelStatus,
  ImageReplacement,
  PageContent,
  PageFrames,
  PageLines,
  PageImage,
  ReplaceReport,
  TextFlow,
  TextEdit,
  TextEditReport,
  TextFrameEdit,
  TextFrameReport,
  TextRun,
  ModelDownloadProgress,
  OcrEngineInfo,
  OcrOptions,
  OcrReport,
  OcrRegionText,
  OfficeEngineId,
  OfficeEngineInfo,
  OpOutcome,
  OutlineNode,
  PageAnalysis,
  PagePreview,
  PageNumberOptions,
  PagePlacement,
  PdfaReport,
  PresetInfo,
  PrivacyAudit,
  ProtectOptions,
  ProtectionInfo,
  RedactOptions,
  RedactReport,
  RedactScan,
  RepairReport,
  RotateMode,
  ScanExportOptions,
  ScannerSupport,
  ScanPage,
  ScanPoint,
  ScanProcessOptions,
  ScanResult,
  SearchResult,
  ShredderOptions,
  ShredderReport,
  SendTicket,
  ShellProgress,
  SourceKind,
  SourceRef,
  SplitMode,
  StampSet,
  TableExportReport,
  TableFormat,
  TableOptions,
  TextLayerReport,
  TextToPdfOptions,
  ToDocxOptions,
  ToImagesOptions,
  ToPptxOptions,
  ToTextOptions,
  ToXlsxOptions,
  TransferFinished,
  TransferProgress,
  TransferResult,
  TranslationConfig,
  TranslationModelStatus,
  TranslationProgress,
  TranslationResult,
  TranslatorStatus,
  LocalEngine,
  ViewRect,
  WatermarkOptions,
} from './types';

import type { MessageKey } from '../lang/areas';
import { t } from '../lang/core';

// ---------------------------------------------------------------------------
// Инфраструктура
// ---------------------------------------------------------------------------

/** Приложение запущено внутри Tauri, а не в браузере? */
export function isDesktop(): boolean {
  return typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;
}

/** Ошибка ядра с машиночитаемым кодом. */
export class CoreFailure extends Error {
  readonly code: CoreError['code'];

  constructor(error: CoreError) {
    super(error.message);
    this.name = 'CoreFailure';
    this.code = error.code;
  }

  /** Документ требует пароля — интерфейсу нужно его запросить. */
  get needsPassword(): boolean {
    return this.code === 'PASSWORD_REQUIRED' || this.code === 'WRONG_PASSWORD';
  }

  /** Не хватает внешней программы — покажем ссылку на установку. */
  get needsTool(): boolean {
    return this.code === 'TOOL_MISSING';
  }

  /** Операцию остановил сам человек — это не ошибка, и красного уведомления не надо. */
  get cancelled(): boolean {
    return this.code === 'CANCELLED';
  }
}

function normalizeError(raw: unknown): CoreFailure {
  if (raw && typeof raw === 'object' && 'code' in raw && 'message' in raw) {
    return new CoreFailure(raw as CoreError);
  }
  return new CoreFailure({ code: 'GENERIC', message: String(raw) });
}

async function call<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  if (!isDesktop()) {
    throw new CoreFailure({
      code: 'GENERIC',
      message: t('app.browserOnly'),
    });
  }
  const { invoke } = await import('@tauri-apps/api/core');
  try {
    return await invoke<T>(command, args);
  } catch (raw) {
    throw normalizeError(raw);
  }
}

// ---------------------------------------------------------------------------
// Диалоги и файловая система
// ---------------------------------------------------------------------------

export interface FileFilter {
  /**
   * Название фильтра — ключ надписи.
   *
   * Имя показывается в диалоге Windows, и переводить его надо на языке
   * интерфейса: ключ разворачивается прямо перед вызовом диалога.
   */
  nameKey: MessageKey;
  extensions: string[];
}

/** Имена фильтров — на текущем языке интерфейса. */
function localizedFilters(filters: FileFilter[]): { name: string; extensions: string[] }[] {
  return filters.map((filter) => ({ name: t(filter.nameKey), extensions: filter.extensions }));
}

export const PDF_FILTER: FileFilter = { nameKey: 'file.pdf', extensions: ['pdf'] };
export const READABLE_FILTER: FileFilter = {
  nameKey: 'file.documents',
  extensions: [
    'pdf',
    'djvu',
    'djv',
    'docx',
    'doc',
    'xlsx',
    'xls',
    'pptx',
    'ppt',
    'odt',
    'rtf',
    'html',
    'htm',
    'txt',
    'fb2',
    'fb2zip',
    'epub',
    'mobi',
    'azw',
    'azw3',
    'prc',
    'cbz',
    'cbr',
    'cb7',
    'cbt',
  ],
};
export const BOOK_FILTER: FileFilter = {
  nameKey: 'file.books',
  extensions: [
    'fb2',
    'fb2zip',
    'epub',
    'mobi',
    'azw',
    'azw3',
    'prc',
    'cbz',
    'cbr',
    'cb7',
    'cbt',
  ],
};
export const IMAGE_FILTER: FileFilter = {
  nameKey: 'file.images',
  extensions: ['jpg', 'jpeg', 'png', 'webp', 'bmp', 'tif', 'tiff', 'gif'],
};

export async function pickFiles(
  filters: FileFilter[] = [PDF_FILTER],
  multiple = true,
): Promise<string[]> {
  if (!isDesktop()) return [];
  const dialog = await import('@tauri-apps/plugin-dialog');
  const selected = await dialog.open({ multiple, filters: localizedFilters(filters) });
  if (!selected) return [];
  return Array.isArray(selected) ? selected : [selected];
}

// ---------------------------------------------------------------------------
// Память о последней папке сохранения
// ---------------------------------------------------------------------------
//
// Ядро выводит имя выходного файла из имени исходника, а значит и каталог
// предлагает тот, где лежит исходник. Для одной операции это разумно, а для
// работы — нет: пользователь складывает результаты в свою папку, и каждый раз
// доходит до неё заново, потому что диалог упорно открывается там, где лежал
// документ. Отсюда и ощущение, что файл сохранился не туда.
//
// Запоминаем каталог здесь, в единственной точке вызова диалогов, — тогда его
// получают все четырнадцать инструментов сразу и ни один не забудет.

const LAST_DIR_KEY = 'marinpdf.lastOutputDir';

/**
 * Папка, заданная в настройках.
 *
 * Пустая строка означает «не задана» — тогда работает память о последней
 * выбранной папке, как и раньше. Непустая перебивает её: человек один раз
 * сказал «складывай результаты сюда», и дальше диалоги сохранения открываются
 * там, а не там, где лежит исходник.
 */
const PREFERRED_DIR_KEY = 'marinpdf.preferredOutputDir';

/** Задать папку для сохранения из настроек. */
export function setPreferredOutputDir(dir: string): void {
  try {
    if (dir) window.localStorage.setItem(PREFERRED_DIR_KEY, dir);
    else window.localStorage.removeItem(PREFERRED_DIR_KEY);
  } catch {
    // см. ниже
  }
}

function rememberOutputDir(chosen: string) {
  const cut = Math.max(chosen.lastIndexOf('\\'), chosen.lastIndexOf('/'));
  if (cut > 0) {
    try {
      window.localStorage.setItem(LAST_DIR_KEY, chosen.slice(0, cut));
    } catch {
      // Приватный режим или запрет на хранилище — не повод ронять сохранение.
    }
  }
}

/** Подставляет подходящий каталог, сохраняя предложенное ядром имя файла. */
function withRememberedDir(suggested: string): string {
  let remembered: string | null;
  try {
    remembered =
      window.localStorage.getItem(PREFERRED_DIR_KEY) ||
      window.localStorage.getItem(LAST_DIR_KEY);
  } catch {
    remembered = null;
  }
  if (!remembered) return suggested;

  const cut = Math.max(suggested.lastIndexOf('\\'), suggested.lastIndexOf('/'));
  const name = cut >= 0 ? suggested.slice(cut + 1) : suggested;
  const separator = remembered.includes('\\') ? '\\' : '/';
  return `${remembered.replace(/[\\/]+$/, '')}${separator}${name}`;
}

export async function pickDirectory(title?: string): Promise<string | null> {
  if (!isDesktop()) return null;
  const dialog = await import('@tauri-apps/plugin-dialog');
  const selected = await dialog.open({
    directory: true,
    multiple: false,
    title,
    defaultPath: withRememberedDir('') || undefined,
  });
  if (typeof selected === 'string') {
    // Каталог запоминаем целиком: у него нет имени файла, которое надо отрезать.
    try {
      window.localStorage.setItem(LAST_DIR_KEY, selected);
    } catch {
      // см. выше
    }
    return selected;
  }
  return null;
}

export async function pickSavePath(
  defaultPath: string,
  filters: FileFilter[] = [PDF_FILTER],
): Promise<string | null> {
  if (!isDesktop()) return null;
  const dialog = await import('@tauri-apps/plugin-dialog');
  const selected = await dialog.save({
    defaultPath: withRememberedDir(defaultPath),
    filters: localizedFilters(filters),
  });
  if (selected) rememberOutputDir(selected);
  return selected ?? null;
}

// ---------------------------------------------------------------------------
// Окружение
// ---------------------------------------------------------------------------

export const environment = () => call<AppEnvironment>('app_environment');

/**
 * Спрашивает GitHub о последнем релизе: есть ли обновление и что в нём.
 *
 * Запрос идёт из ядра: политика безопасности окна наружу не пускает.
 */
export const appUpdateCheck = () => call<UpdateInfo>('app_update_check');

/** Скачивает установщик обновления и отдаёт путь к файлу. */
export const appUpdateDownload = () => call<string>('app_update_download');

/**
 * Готовит установку: программа закроется, установщик запустится сам.
 *
 * Установщик переписывает файлы программы, а программа их держит, пока
 * работает: запускает его помощник, и тот ждёт закрытия программы.
 */
export const appUpdateInstall = (path: string) =>
  call<void>('app_update_install', { path });

/** Отменяет подготовленную установку: установщик не запустится. */
export const appUpdateCancel = () => call<void>('app_update_cancel');
/**
 * Интерфейс нарисован — пора показать главное окно.
 *
 * До этого момента окно скрыто, а человек видит загрузочное. Так не бывает
 * белой вспышки на запуске. В браузере ядро недоступно — команда не нужна.
 */
export const appReady = async (): Promise<void> => {
  if (!isDesktop()) return;
  await call<void>('app_ready');
};
/** Оформление Windows: тема и акцент. В браузере ядро недоступно — это «не знаю». */
export const systemTheme = () => call<SystemTheme>('system_theme');
export const fileStat = (path: string) => call<FileStat>('file_stat', { path });
export const classifyFile = (input: string) => call<SourceKind>('classify_file', { input });
export const suggestOutput = (source: string, suffix: string, extension: string) =>
  call<string>('suggest_output', { source, suffix, extension });
export const revealInExplorer = (path: string) => call<void>('reveal_in_explorer', { path });

/** Принтеры, установленные в системе. */
export const listPrinters = () => call<PrinterInfo[]>('list_printers');

/** Какой лист выбран у принтера — для пропорций в предпросмотре. */
export const printerPaper = (printer: string) => call<PaperInfo>('printer_paper', { printer });

/** Полный перечень возможностей принтера: форматы, лотки, носители, разрешения. */
export const printerCapabilities = (printer: string) =>
  call<PrinterCapabilities>('printer_capabilities', { printer });

/** Печать своими силами: движок рисует страницы прямо в контекст принтера. */
export const printDocument = (source: SourceRef, options?: PrintOptions) =>
  call<PrintReport>('print_document', { source, options });

/**
 * Прогревает принтер: поднимает соединение с аппаратом заранее.
 *
 * На сетевом принтере открытие занимает десятки секунд, и без прогрева
 * человек ждёт их, нажав «Печать». Здесь соединение поднимается заранее —
 * команда возвращается сразу, прогрев идёт в фоне.
 */
export const warmUpPrinter = (printer: string) => call<void>('warm_up_printer', { printer });

/** Прогрет ли принтер: поднято ли с ним соединение. */
export const printerWarm = (printer: string) => call<boolean>('printer_warm', { printer });

/** Запасной путь: отдать файл программе, назначенной для PDF. */
/** Окно свойств принтера — окно самого драйвера. `null` — нажали «Отмена». */
export const printerProperties = (printer: string, options?: PrintOptions) =>
  call<PrinterSetup | null>('printer_properties', { printer, options });

/** Стандартный диалог печати Windows; печатает наш путь. `null` — не стали. */
export const printWithSystemDialog = (source: SourceRef, pageCount: number) =>
  call<PrintReport | null>('print_with_system_dialog', { source, pageCount });

/**
 * Отдать документ системе: окно «Поделиться» Windows, а если его нет — почта.
 *
 * Файл берётся тот, что открыт сейчас: после правки «на месте» это временная
 * копия со всеми изменениями, поэтому получатель увидит документ таким же,
 * каким он на экране, — даже если «Сохранить» ещё не нажимали.
 */
export const shareDocument = (path: string, title?: string) =>
  call<ShareOutcome>('share_document', { path, title });

/** «Сохранить как»: копия документа по выбранному пути. */
export const copyDocument = (source: string, target: string) =>
  call<string>('copy_document', { source, target });

/** Свежий путь во временном каталоге — под правку открытого документа. */
export const scratchDocument = (name: string, extension = 'pdf') =>
  call<string>('scratch_document', { name, extension });

/**
 * Удалить черновики, которые документу больше не нужны. Возвращает, сколько
 * файлов удалено.
 *
 * Разбирать, где чей файл, здесь не нужно: ядро удаляет только внутри своей
 * временной папки, а путь к файлу пользователя — он лежит в истории правок
 * первым шагом — отвергает само.
 */
export const discardDrafts = (paths: string[]) => call<number>('discard_drafts', { paths });

/**
 * Вкладка встала на файл: лежит ли он во временной папке приложения — скан,
 * сохранённый туда по ошибке, черновик, открытый из проводника. Такой документ
 * ведётся как ещё не сохранённый. Сравнивать пути здесь нельзя: где эта папка
 * и как её путь пишется на самом деле, знает только ядро.
 *
 * Не справка: временному файлу ядро заодно продлевает срок — его сутки
 * считаются с последнего открытия. Звать при открытии и после записи.
 */
export const claimScratchFile = (path: string) => call<boolean>('claim_scratch_file', { path });

/** Новый документ из пустых листов. Возвращает путь во временном каталоге. */
export const newDocument = (options?: BlankOptions) =>
  call<string>('new_document', { options });

/**
 * Файлы, которые ядро ждёт, чтобы открыть их.
 *
 * Забираем командой, а не ждём события: файлы могут прийти раньше, чем
 * интерфейс на событие подпишется (программа грузится секунды), и событие
 * ушло бы в пустоту вместе с файлом. Очередь в ядре этот момент переживает.
 *
 * Очередь очищается: забрать — значит открыть.
 */
export const takeOpenFiles = () => call<string[]>('take_open_files');

// ---------------------------------------------------------------------------
// Чтение
// ---------------------------------------------------------------------------

export const documentInfo = (source: SourceRef) => call<DocumentInfo>('document_info', { source });

/**
 * Признак текстового слоя по страницам.
 *
 * Ленивый: ядро поднимает объектную модель документа только здесь, уже после
 * того как вкладка открыта и страницы нарисованы.
 */
export const documentTextLayer = (source: SourceRef) =>
  call<TextLayerReport>('document_text_layer', { source });

/**
 * Пропуск к документу для протокола `pdfpage://`.
 *
 * Растр страниц через IPC больше не ходит вовсе: страница, эскиз и снимок
 * области приезжают картинками по адресу, а здесь выдаётся только пропуск,
 * который в этот адрес подставляется. Адреса собирает `api/pages.ts`.
 *
 * `owner` — идентификатор вкладки. Новая выдача гасит прежний пропуск той же
 * вкладки, поэтому отзывать его перед каждой правкой не нужно.
 */
export const grantPageAccess = (owner: string, source: SourceRef) =>
  call<string>('grant_page_access', { owner, source });

/**
 * Меняет файл под уже выданным пропуском, сохраняя сам пропуск.
 *
 * `pages` — страницы, которых коснулась правка; пусто — правка могла тронуть
 * любую страницу. `null` в ответе — пропуска у вкладки не было, и его надо
 * выдать заново.
 */
export const repointPageAccess = (owner: string, source: SourceRef, pages: number[] | null) =>
  call<string | null>('repoint_page_access', { owner, source, pages });

/** Размер системного курсора Windows в точках — для своих курсоров. */
export const systemCursorSize = () => call<number>('system_cursor_size');

/** Отзыв пропуска — вкладку закрыли. */
export const revokePageAccess = (owner: string) =>
  call<void>('revoke_page_access', { owner });

/**
 * Какие страницы сейчас на экране.
 *
 * Ядро рисует страницы по очереди и без этого знания брало задания по порядку
 * запросов браузера, а браузер просит картинки в порядке документа: первым
 * доезжал последний лист, а видимый — последним. На книге это и было
 * «рывками»: картинки появлялись снизу вверх.
 */
export const setPageViewport = (token: string, from: number, to: number) =>
  call<void>('set_page_viewport', { token, from, to });

export const extractText = (source: SourceRef, pages?: number[]) =>
  call<string>('extract_text', { source, pages });

/**
 * Поиск по тексту документа.
 *
 * Ядро ищет на потоке отрисовки, где документ уже открыт, и отдаёт рамки
 * найденного — в тех же координатах, что и слова текстового слоя. Поэтому
 * подсветка ложится прямо на напечатанный текст, а переход к совпадению
 * знает, **где именно** оно на странице.
 */
export const searchDocument = (token: string, query: string, join?: number) =>
  call<SearchResult>('search_document', { token, query, join });

export const documentOutline = (source: SourceRef) =>
  call<OutlineNode[]>('document_outline', { source });

export const formFields = (source: SourceRef) => call<FormFieldInfo[]>('form_fields', { source });

/** Поля интерактивной формы с рамками, видом и параметрами — для заполнения. */
export const getFormFields = (source: SourceRef) => call<FormFieldDto[]>('get_form_fields', { source });

/** Записывает значения полей и строит их внешний вид. */
export const saveFormFields = (source: SourceRef, values: FormValue[], output?: string) =>
  call<OpOutcome>('save_form_fields', { source, values, output });

/**
 * Цели документа: заголовки таблиц, рисунков и приложений.
 *
 * Проход по всему документу стоит времени, поэтому вызывается один раз на
 * документ и живёт в кэше ядра.
 */
export const crossrefHeadings = (source: SourceRef) =>
  call<HeadingBox[]>('crossref_headings', { source });

/**
 * Глоссарий документа: сокращения и их расшифровки.
 *
 * Расшифровки ищутся в тексте самой статьи, поэтому подсказка по сокращению
 * получается из того же файла, который читают. Проход по всему документу
 * стоит времени — вызывается один раз на документ и живёт в кэше ядра.
 */
export const glossary = (source: SourceRef) => call<GlossaryEntry[]>('glossary', { source });

/**
 * Обновить справочник сокращений Минздрава.
 *
 * Справочник лежит в кэше на диске и подтягивается сам; кнопка нужна, чтобы
 * обновить его после обновления на сайте. Возвращает число записей.
 */
export const refreshTerms = () => call<number>('refresh_terms');

// ---------------------------------------------------------------------------
// Организация
// ---------------------------------------------------------------------------

export const mergeDocuments = (
  sources: SourceRef[],
  options?: MergeOptions,
  output?: string,
) => call<OpOutcome>('merge_documents', { sources, options, output });

export const splitDocument = (source: SourceRef, mode: SplitMode, outputDir?: string) =>
  call<OpOutcome>('split_document', { source, mode, outputDir });

export const extractPages = (source: SourceRef, pages: string, output?: string) =>
  call<OpOutcome>('extract_pages', { source, pages, output });

export const deletePages = (source: SourceRef, pages: string, output?: string) =>
  call<OpOutcome>('delete_pages', { source, pages, output });

/** Пустые страницы документа: номера и измерения, по которым их нашли. */
export const detectBlankPages = (source: SourceRef) =>
  call<BlankPageInfo[]>('detect_blank_pages', { source });

/** Удаляет выбранные пустые страницы. */
export const removeBlankPages = (source: SourceRef, pages: number[], output?: string) =>
  call<OpOutcome>('remove_blank_pages', { source, pages, output });

export const organizePages = (source: SourceRef, plan: PagePlacement[], output?: string) =>
  call<OpOutcome>('organize_pages', { source, plan, output });

/**
 * Вставить страницы другого PDF после указанной страницы (`after` = 0 — в начало).
 *
 * Документ-получатель сохраняет закладки, поля форм и метаданные.
 */
export const insertPages = (
  source: SourceRef,
  other: SourceRef,
  after: number,
  output?: string,
) => call<OpOutcome>('insert_pages', { source, other, after, output });

export const rotatePages = (
  source: SourceRef,
  angle: number,
  pages?: string,
  mode?: RotateMode,
  output?: string,
) => call<OpOutcome>('rotate_pages', { source, pages, angle, mode, output });

// ---------------------------------------------------------------------------
// Оптимизация
// ---------------------------------------------------------------------------

export const compressDocument = (
  source: SourceRef,
  options?: CompressOptions,
  output?: string,
  jobId?: string,
) => call<CompressReport>('compress_document', { source, options, output, jobId });

/**
 * Прогноз размера файла после сжатия по выбранным параметрам.
 *
 * Считает ядро: клиент не знает ни числа пикселей картинок, ни их
 * разрешения на странице, а без этого прогноз был бы догадкой.
 */
export const estimateCompressedSize = (source: SourceRef, options?: CompressOptions) =>
  call<SizeForecast>('estimate_compressed_size', { source, options });

/** Сжатие до заданного размера: ядро само подбирает ступень. */
export const compressToTargetSize = (
  source: SourceRef,
  options: TargetCompressOptions,
  output?: string,
  jobId?: string,
) => call<TargetCompressReport>('compress_to_target_size', { source, options, output, jobId });

export const repairDocument = (source: SourceRef, output?: string) =>
  call<RepairReport>('repair_document', { source, output });

// ---------------------------------------------------------------------------
// Редактирование
// ---------------------------------------------------------------------------

export const addWatermark = (
  source: SourceRef,
  options: WatermarkOptions,
  output?: string,
  jobId?: string,
) => call<OpOutcome>('add_watermark', { source, options, output, jobId });

export const addPageNumbers = (
  source: SourceRef,
  options?: PageNumberOptions,
  output?: string,
  jobId?: string,
) => call<OpOutcome>('add_page_numbers', { source, options, output, jobId });

export const cropDocument = (
  source: SourceRef,
  options: CropOptions,
  output?: string,
  jobId?: string,
) => call<OpOutcome>('crop_document', { source, options, output, jobId });

/** Ищет рамку содержимого на страницах — под кнопку автоматической обрезки. */
export const detectContentBox = (
  source: SourceRef,
  pages?: string | null,
  options?: AutoCropOptions,
) => call<ContentBox[]>('detect_content_box', { source, pages, options });

export const applyStamps = (source: SourceRef, stamps: StampSet, output?: string) =>
  call<OpOutcome>('apply_stamps', { source, stamps, output });

export const applyBates = (sources: SourceRef[], options?: BatesOptions, jobId?: string) =>
  call<BatesReport>('apply_bates', { sources, options, jobId });

// ---------------------------------------------------------------------------
// Защита
// ---------------------------------------------------------------------------

export const protectDocument = (source: SourceRef, options: ProtectOptions, output?: string) =>
  call<OpOutcome>('protect_document', { source, options, output });

export const unlockDocument = (source: SourceRef, output?: string) =>
  call<OpOutcome>('unlock_document', { source, output });

/** Снимает запреты на печать, копирование и правку. Пароль владельца не нужен. */
export const removeRestrictions = (source: SourceRef, output?: string) =>
  call<OpOutcome>('remove_restrictions', { source, output });

export const inspectProtection = (source: SourceRef) =>
  call<ProtectionInfo>('inspect_protection', { source });

// ---------------------------------------------------------------------------
// Приватность
// ---------------------------------------------------------------------------

export const piiPresets = () => call<PresetInfo[]>('pii_presets');

export const scanSensitive = (source: SourceRef, options: RedactOptions) =>
  call<RedactScan>('scan_sensitive', { source, options });

export const redactDocument = (source: SourceRef, options: RedactOptions, output?: string) =>
  call<RedactReport>('redact_document', { source, options, output });

export const privacyAudit = (source: SourceRef) => call<PrivacyAudit>('privacy_audit', { source });

export const shredMetadata = (source: SourceRef, options?: ShredderOptions, output?: string) =>
  call<ShredderReport>('shred_metadata', { source, options, output });

// ---------------------------------------------------------------------------
// Конвертация в PDF
// ---------------------------------------------------------------------------

export const imagesToPdf = (inputs: string[], options?: ImagesToPdfOptions, output?: string) =>
  call<OpOutcome>('images_to_pdf', { inputs, options, output });

export const officeEngines = () => call<OfficeEngineInfo[]>('office_engines');

export const officeToPdf = (input: string, output?: string, engine?: OfficeEngineId) =>
  call<OpOutcome>('office_to_pdf', { input, output, engine });

/**
 * Заведён ли пункт контекстного меню проводника «Конвертировать в PDF».
 *
 * Состояние живёт в реестре, а не в настройках приложения: пункт должен
 * пережить переустановку и переезд папки.
 */
export const getExplorerContextMenuStatus = () => call<boolean>('get_explorer_context_menu_status');

/** Включает или выключает пункт контекстного меню проводника. */
export const setExplorerContextMenu = (enabled: boolean) =>
  call<void>('set_explorer_context_menu', { enabled });

/**
 * Окно прогресса подписалось на ход работы — можно начинать.
 *
 * Задание из проводника ждёт этого сигнала: начать раньше — значит потерять
 * первые шаги, а окно их не покажет.
 */
export const shellProgressReady = () => call<void>('shell_progress_ready');

/**
 * Ход работы задания из проводника: событие `app://shell-progress`.
 *
 * Окно прогресса рисует по нему полосу и имя текущего файла.
 */
export const onShellProgress = (handler: (progress: ShellProgress) => void) =>
  subscribe<ShellProgress>('app://shell-progress', handler);

/**
 * Заведён ли пункт в новом меню Проводника (Windows 11).
 *
 * Новое меню Windows 11 не смотрит в реестр: там показываются только
 * команды, зарегистрированные пакетом MSIX. Состояние пакета и спрашивается
 * отдельно от состояния классического глагола.
 */
export const getModernContextMenuStatus = () => call<boolean>('get_modern_context_menu_status');

/** Включает или выключает пункт в новом меню Проводника (Windows 11). */
export const setModernContextMenu = (enabled: boolean) =>
  call<void>('set_modern_context_menu', { enabled });

/**
 * Открывать ли готовый файл в приложении после конвертации или объединения
 * из проводника.
 *
 * Настройку держит ядро, а не окно: задание из проводника выполняет отдельный
 * запуск программы, и в нём настроек интерфейса нет — читать переключатель
 * больше негде.
 */
export const getShellJobOpenAfter = () => call<boolean>('shell_job_open_after');

/** Включает или выключает открытие результата после конвертации. */
export const setShellJobOpenAfter = (open: boolean) =>
  call<void>('set_shell_job_open_after', { open });

export const htmlToPdf = (input: string, options?: HtmlToPdfOptions, output?: string) =>
  call<OpOutcome>('html_to_pdf', { input, options, output });

export const djvuToPdf = (input: string, quality?: number, output?: string) =>
  call<OpOutcome>('djvu_to_pdf', { input, quality, output });

export const textToPdf = (text: string, output: string, options?: TextToPdfOptions) =>
  call<OpOutcome>('text_to_pdf', { text, options, output });

/**
 * Открывает файл любого поддерживаемого формата, конвертируя при необходимости.
 *
 * Вместе с путём возвращает то, на что исходный файл ссылался вовне: у
 * книги это картинки по чужим адресам. Сеть не трогается — интерфейс
 * спрашивает человека отдельно.
 */
export const openAsPdf = (input: string, engine?: OfficeEngineId) =>
  call<OpenedPdf>('open_as_pdf', { input, engine });

/** Внешние ресурсы книги: на что она ссылается вовне. */
export const bookExternalResources = (input: string) =>
  call<BookExternalResource[]>('book_external_resources', { input });

/** Скачивает внешние ресурсы книги — по согласию человека. */
export const bookFetchExternal = (input: string) =>
  call<BookExternalFetched>('book_fetch_external', { input });

/** Кэш собранных книг: сколько места он занимает и где лежит. */
export const bookCacheInfo = () => call<BookCacheInfo>('book_cache_info');

/** Очищает кэш собранных книг. */
export const bookCacheClear = () => call<BookCacheInfo>('book_cache_clear');

// ---------------------------------------------------------------------------
// Конвертация из PDF
// ---------------------------------------------------------------------------

export const pdfToImages = (source: SourceRef, options?: ToImagesOptions, outputDir?: string) =>
  call<OpOutcome>('pdf_to_images', { source, options, outputDir });

export const pdfToText = (source: SourceRef, options?: ToTextOptions, output?: string) =>
  call<OpOutcome>('pdf_to_text', { source, options, output });

export const pdfToMarkdown = (source: SourceRef, pages?: string, output?: string) =>
  call<OpOutcome>('pdf_to_markdown', { source, pages, output });

export const pdfToDocx = (
  source: SourceRef,
  options?: ToDocxOptions,
  output?: string,
  jobId?: string,
) => call<OpOutcome>('pdf_to_docx', { source, options, output, jobId });

export const pdfToXlsx = (
  source: SourceRef,
  options?: ToXlsxOptions,
  output?: string,
  jobId?: string,
) => call<OpOutcome>('pdf_to_xlsx', { source, options, output, jobId });

export const pdfToPptx = (
  source: SourceRef,
  options?: ToPptxOptions,
  output?: string,
  jobId?: string,
) => call<OpOutcome>('pdf_to_pptx', { source, options, output, jobId });

export const pdfToPdfa = (source: SourceRef, output?: string) =>
  call<PdfaReport>('pdf_to_pdfa', { source, output });

// ---------------------------------------------------------------------------
// Данные
// ---------------------------------------------------------------------------

export const extractTables = (source: SourceRef, options?: TableOptions, jobId?: string) =>
  call<ExtractedTable[]>('extract_tables', { source, options, jobId });

export const exportTables = (
  source: SourceRef,
  options?: TableOptions,
  format?: TableFormat,
  outputDir?: string,
  /** Формат для русского Excel: UTF-8 с BOM и разделитель `;`. */
  excel?: boolean,
  jobId?: string,
) => call<TableExportReport>('export_tables', { source, options, format, outputDir, excel, jobId });

export const compareDocuments = (
  old: SourceRef,
  updated: SourceRef,
  options?: DiffOptions,
  jobId?: string,
) => call<DiffReport>('compare_documents', { old, new: updated, options, jobId });

// ---------------------------------------------------------------------------
// Распознавание
// ---------------------------------------------------------------------------

export const ocrEngineInfo = () => call<OcrEngineInfo>('ocr_engine_info');

export const ocrExtractText = (source: SourceRef, options?: OcrOptions, jobId?: string) =>
  call<OcrReport>('ocr_extract_text', { source, options, jobId });

export const ocrMakeSearchable = (
  source: SourceRef,
  options?: OcrOptions,
  output?: string,
  jobId?: string,
) => call<OcrReport>('ocr_make_searchable', { source, options, output, jobId });

export const ocrImagesToPdf = (
  images: string[],
  output: string,
  options?: OcrOptions,
  jobId?: string,
) => call<OcrReport>('ocr_images_to_pdf', { images, options, output, jobId });

/** Остановить распознавание: между страницами, текущая дорабатывает. */
export const cancelOcr = (jobId: string) => call<boolean>('ocr_cancel', { jobId });

/**
 * Остановить долгую операцию по номеру задания: сжатие, водяной знак, нумерацию,
 * обрезку, конвертацию в офисный формат, таблицы и сравнение.
 *
 * Остановка срабатывает на границе страницы, картинки или документа: текущая
 * часть дорабатывается, а недописанный файл не остаётся.
 */
export const cancelJob = (jobId: string) => call<boolean>('op_cancel', { jobId });

// ---------------------------------------------------------------------------
// Разметка
// ---------------------------------------------------------------------------

export const applyMarkup = (source: SourceRef, items: MarkupPayload[], output?: string) =>
  call<MarkupReport>('apply_markup', { source, items, output });

/**
 * Снять записанную разметку.
 *
 * Убираются потоки содержимого с меткой элемента — то, что лежит в самом
 * файле. Цензурирование снять нельзя: текст под плашкой уже удалён из
 * документа, и вернуть его нечем.
 */
export const removeMarkup = (source: SourceRef, marks: MarkupMark[], output?: string) =>
  call<number>('remove_markup', { source, marks, output });

/**
 * Взять цвет с экрана: ждёт щелчка по нужному пикселю.
 *
 * Своя пипетка на GDI, а не `EyeDropper` браузера: в WebView2 тот API не
 * умеет показывать свою панель и отказывает молча.
 */
export const pickScreenColor = () => call<string | null>('pick_screen_color');

/** Цвет под курсором прямо сейчас — для подсказки, пока пипетка включена. */
export const screenColorUnderCursor = () => call<string | null>('screen_color_under_cursor');

// ---------------------------------------------------------------------------
// Редактор
// ---------------------------------------------------------------------------

/** Картинки страницы: имена ресурсов, размеры и места на листе. */
export const editorListImages = (source: SourceRef, page: number) =>
  call<PageImage[]>('editor_list_images', { source, page });

/** Меняет картинку по имени ресурса; поток страницы не трогается. */
export const editorReplaceImage = (source: SourceRef, request: ImageReplacement, output?: string) =>
  call<ReplaceReport>('editor_replace_image', { source, request, output });

/** Аннотации `/FreeText` и `/Square` со своим внешним видом. */
export const editorAddAnnotations = (source: SourceRef, annotations: AnnotationSet, output?: string) =>
  call<AnnotationReport>('editor_add_annotations', { source, annotations, output });

/** Распакованный поток содержимого страницы — строкой в Latin-1. */
export const editorReadContent = (source: SourceRef, page: number) =>
  call<PageContent>('editor_read_content', { source, page });

/** Записывает изменённый поток: проверка синтаксиса, Flate, новый объект. */
export const editorWriteContent = (source: SourceRef, page: number, text: string, output?: string) =>
  call<ContentReport>('editor_write_content', { source, page, text, output });

/** Показы текста на странице: текст, место, шрифт, кегль и цвет. */
export const editorListText = (source: SourceRef, page: number) =>
  call<TextRun[]>('editor_list_text', { source, page });

/** Заменяет текст показа: шрифтом документа, а если в нём нет букв — своим. */
export const editorReplaceText = (source: SourceRef, edit: TextEdit, output?: string) =>
  call<TextEditReport>('editor_replace_text', { source, edit, output });

/** Строки и абзацы страницы: показы, собранные группировкой текстового слоя. */
export const editorListLines = (source: SourceRef, page: number) =>
  call<PageLines>('editor_list_lines', { source, page });

/** Заменяет текст строки; правятся только показы, в которые попала разница. */
export const editorReplaceLine = (source: SourceRef, edit: LineEdit, output?: string) =>
  call<LineEditReport>('editor_replace_line', { source, edit, output });

/** Ищет текст в документе и меняет его: страница 0 — весь документ. */
export const editorReplaceAllText = (source: SourceRef, request: TextReplace, output?: string) =>
  call<TextReplaceReport>('editor_replace_all_text', { source, request, output });

/** Абзацные рамки страницы: абзацы колонок, ячейки таблиц, строки плашек и отдельные строки. */
export const editorListFrames = (source: SourceRef, page: number) =>
  call<PageFrames>('editor_list_frames', { source, page });

/**
 * Записывает правку рамки: старый текст снимается, новый верстается в новую
 * рамку, а блоки ниже сдвигаются на разницу высот. Пустой `frame` — новая
 * рамка поверх страницы («Добавить текст»).
 */
export const editorCommitTextFrame = (source: SourceRef, edit: TextFrameEdit, output?: string) =>
  call<TextFrameReport>('editor_commit_text_frame', { source, edit, output });

/**
 * Распознаёт текст в рамке блока: шрифт блока прочесть нельзя, а картинка
 * страницы читается всегда.
 */
export const editorRecognizeFrameText = (
  source: SourceRef,
  page: number,
  rect: ViewRect,
  options?: OcrOptions,
) => call<OcrRegionText>('editor_recognize_frame_text', { source, page, rect, options });

/** Модель разметки абзацев: лежит ли файл там, где его ждут. */
export const layoutModelStatus = () => call<LayoutModelStatus>('layout_model_status');

/** Блок текста с переносом по словам; остаток — на новые листы. */
export const editorInsertText = (source: SourceRef, flow: TextFlow, output?: string) =>
  call<FlowReport>('editor_insert_text', { source, flow, output });

/** Новая картинка в рамке на листе; пропорции сохраняются. */
export const editorInsertImage = (source: SourceRef, request: ImageInsertion, output?: string) =>
  call<InsertReport>('editor_insert_image', { source, request, output });

/** Снимает картинку со страницы — и из ресурсов, если её больше никто не рисует. */
export const editorRemoveImage = (source: SourceRef, request: ImageRemoval, output?: string) =>
  call<RemoveReport>('editor_remove_image', { source, request, output });

/** Положение, стороны, поворот и отражение одного места картинки. */
export const editorTransformImage = (source: SourceRef, request: ImageTransform, output?: string) =>
  call<OpOutcome>('editor_transform_image', { source, request, output });

/** Сохраняет картинку страницы в файл: JPEG — как лежит, остальное — через PDFium. */
export const editorExtractImage = (source: SourceRef, request: ImageExtraction) =>
  call<ExtractReport>('editor_extract_image', { source, request });

// ---------------------------------------------------------------------------
// Рецензирование
// ---------------------------------------------------------------------------

/** Пометки с комментариями всего документа — по страницам, сверху вниз. */
export const reviewList = (source: SourceRef) => call<ReviewThread[]>('review_list', { source });

export const reviewAdd = (source: SourceRef, mark: ReviewMark, output?: string) =>
  call<ReviewReport>('review_add', { source, mark, output });

export const reviewReply = (source: SourceRef, request: ReviewReply, output?: string) =>
  call<ReviewReport>('review_reply', { source, request, output });

export const reviewSetState = (source: SourceRef, request: ReviewStateChange, output?: string) =>
  call<ReviewReport>('review_set_state', { source, request, output });

export const reviewEdit = (source: SourceRef, request: ReviewEdit, output?: string) =>
  call<ReviewReport>('review_edit', { source, request, output });

export const reviewDelete = (source: SourceRef, request: ReviewRemoval, output?: string) =>
  call<ReviewReport>('review_delete', { source, request, output });

/** Убирает разом выполненные правки или все — одной правкой документа. */
export const reviewClear = (source: SourceRef, request: ReviewClear, output?: string) =>
  call<ReviewClearReport>('review_clear', { source, request, output });

// ---------------------------------------------------------------------------
// Гиперссылки
// ---------------------------------------------------------------------------

export const addLink = (
  source: SourceRef,
  page: number,
  rect: MarkupRect,
  target: LinkTarget,
  output?: string,
) => call<OpOutcome>('add_link', { source, page, rect, target, output });

/** Ссылка на выделенный текст: у каждой строки выделения своя рамка. */
export const addLinkRects = (
  source: SourceRef,
  page: number,
  rects: MarkupRect[],
  target: LinkTarget,
  output?: string,
) => call<OpOutcome>('add_link_rects', { source, page, rects, target, output });

export const removeLink = (source: SourceRef, page: number, rect: MarkupRect, output?: string) =>
  call<OpOutcome>('remove_link', { source, page, rect, output });

/** Делает ссылками адреса, набранные в тексте. */
export const autolink = (source: SourceRef, output?: string) =>
  call<AutolinkReport>('autolink', { source, output });

/**
 * Ищет QR-коды в области листа.
 *
 * Область — прямоугольник в пунктах от левого верхнего угла видимой
 * страницы: та же система координат, в которой нарисован прямоугольник на
 * листе. Ответ — рамки кодов в долях листа и то, что в них зашито.
 */
export const qrRegionCodes = (source: SourceRef, page: number, rect: BoxRect) =>
  call<QrCodeHit[]>('qr_region_codes', { source, page, rect });

/** Ставит ссылки по контуру найденных QR-кодов. */
export const qrSaveLinks = (source: SourceRef, items: QrLinkItem[], output?: string) =>
  call<OpOutcome>('qr_save_links', { source, items, output });

/** Установленные гарнитуры с кириллицей, которые ядро умеет внедрить. */
export const systemFonts = () => call<SystemFontFamily[]>('system_fonts');

/** Открывает ссылку из документа. Схему проверяет ядро: только http, https, mailto. */
export const openLink = (uri: string) => call<void>('open_link', { uri });

// ---------------------------------------------------------------------------
// Перевод
// ---------------------------------------------------------------------------

export const translatorStatus = () => call<TranslatorStatus>('translator_status');

export const translateText = (text: string, config?: TranslationConfig) =>
  call<TranslationResult>('translate_text', { text, config });

export const translateDocument = (
  source: SourceRef,
  options?: DocumentTranslationOptions,
  output?: string,
  jobId?: string,
) => call<DocumentTranslationReport>('translate_document', { source, options, output, jobId });

export const cancelTranslation = (jobId: string) => call<boolean>('translate_cancel', { jobId });

/**
 * Локальные модели перевода для направления: что выбрать и кто сработает.
 *
 * Список зависит от скачанных моделей, поэтому он запрашивается, а не лежит
 * в настройках.
 */
export const translateLocalEngines = (source: string, target: string) =>
  call<LocalEngine[]>('translate_local_engines', { source, target });

export const downloadTranslationModel = (source: string, target: string) =>
  call<TranslationModelStatus[]>('download_translation_model', { source, target });

export const removeTranslationModel = (source: string, target: string) =>
  call<TranslationModelStatus[]>('remove_translation_model', { source, target });

// ---------------------------------------------------------------------------
// Пакетная обработка
// ---------------------------------------------------------------------------

export const runBatch = (job: BatchJob, jobId?: string) =>
  call<BatchReport>('batch_run', { job, jobId });

export const cancelBatch = (jobId: string) => call<boolean>('batch_cancel', { jobId });

/** Ответ на вопрос по ходу дела: пропустить, заменить другим файлом, остановиться. */
export const answerBatch = (jobId: string, answer: BatchAnswer) =>
  call<boolean>('batch_answer', { jobId, answer });

export const collectPdfFiles = (dir: string, recursive?: boolean) =>
  call<string[]>('collect_pdf_files', { dir, recursive });

// ---------------------------------------------------------------------------
// Прямая передача
// ---------------------------------------------------------------------------

export const startSend = (files: string[], sessionId?: string) =>
  call<SendTicket>('p2p_send', { request: { files, sessionId } });

export const cancelTransfer = (sessionId: string) => call<boolean>('p2p_cancel', { sessionId });

export const receiveFiles = (
  code: string,
  outputDir: string,
  directAddress?: string,
  sessionId?: string,
) => call<TransferResult>('p2p_receive', { request: { code, outputDir, directAddress, sessionId } });

// ---------------------------------------------------------------------------
// События
// ---------------------------------------------------------------------------

type Unsubscribe = () => void;

async function subscribe<T>(event: string, handler: (payload: T) => void): Promise<Unsubscribe> {
  if (!isDesktop()) return () => undefined;
  const { listen } = await import('@tauri-apps/api/event');
  const stop = await listen<T>(event, (message) => handler(message.payload));
  return stop;
}

export const onBatchProgress = (handler: (progress: BatchProgress) => void) =>
  subscribe<BatchProgress>('batch://progress', handler);

export const onBatchQuestion = (handler: (question: BatchQuestion) => void) =>
  subscribe<BatchQuestion>('batch://question', handler);

export const onModelDownloadProgress = (handler: (progress: ModelDownloadProgress) => void) =>
  subscribe<ModelDownloadProgress>('translate://model-progress', handler);

export const onTranslationProgress = (handler: (progress: TranslationProgress) => void) =>
  subscribe<TranslationProgress>('translate://progress', handler);

export const onOcrProgress = (handler: (progress: OcrJobProgress) => void) =>
  subscribe<OcrJobProgress>('ocr://progress', handler);

/**
 * Ход работы операций над страницами: событие `op://progress`.
 *
 * Событие общее на все инструменты, поэтому подписчик смотрит на имя
 * операции в полезной нагрузке и берёт только своё.
 */
export const onOpProgress = (handler: (progress: OpProgress) => void) =>
  subscribe<OpProgress>('op://progress', handler);

export const onConvertProgress = (handler: (progress: ConvertProgress) => void) =>
  subscribe<ConvertProgress>('convert://progress', handler);

export const onTransferProgress = (handler: (progress: TransferProgress) => void) =>
  subscribe<TransferProgress>('p2p://progress', handler);

export const onTransferFinished = (handler: (result: TransferFinished) => void) =>
  subscribe<TransferFinished>('p2p://finished', handler);

/**
 * Вторую копию приложения запустили с файлами — открыть их здесь.
 *
 * Приходит из плагина «один экземпляр»: сама вторая копия к этому моменту уже
 * завершилась, а её аргументы достались нам.
 *
 * Событие — только сигнал «появились файлы». Сами пути берём из очереди в
 * ядре (`takeOpenFiles`): событие могло прийти, пока интерфейс ещё не
 * подписан, и тогда файл потерялся бы — очередь этот момент переживает.
 */
export const onOpenFiles = (handler: () => void) =>
  subscribe<string[]>('app://open-files', () => handler());

/**
 * Закрытие окна — крестиком, Alt+F4, с панели задач. `confirm` решает,
 * закрывать ли: `false` оставляет окно открытым.
 *
 * Пока обработчик подписан, ядро само окно не закрывает вовсе: Tauri отдаёт
 * решение странице и ждёт от неё `destroy()` (отсюда право
 * `core:window:allow-destroy`). Поэтому `confirm` не имеет права упасть —
 * исключение означало бы окно, которое не закрывается ничем, кроме
 * диспетчера задач. Сломалось что-то — закрываемся: потерять черновик лучше,
 * чем запереть человека в программе.
 */
export async function onWindowCloseRequested(confirm: () => Promise<boolean>): Promise<Unsubscribe> {
  if (!isDesktop()) return () => undefined;
  const { getCurrentWindow } = await import('@tauri-apps/api/window');
  return getCurrentWindow().onCloseRequested(async (event) => {
    const allowed = await confirm().catch(() => true);
    if (!allowed) event.preventDefault();
  });
}

/**
 * Полноэкранный режим окна: режим чтения отдаёт экрану только документ.
 *
 * Окно без рамки, поэтому «развернуть» и «полноэкранный» — разные вещи:
 * развёрнутое окно оставляет панель задач, а полноэкранное закрывает весь
 * экран. Право на него выдано отдельно (`core:window:allow-set-fullscreen`).
 *
 * Сбой не роняет режим чтения: без полноэкранного окна документ всё равно
 * читается, просто с обвязкой вокруг.
 */
export async function setFullscreen(on: boolean): Promise<void> {
  if (!isDesktop()) return;
  const { getCurrentWindow } = await import('@tauri-apps/api/window');
  await getCurrentWindow().setFullscreen(on).catch(() => undefined);
}

// ---------------------------------------------------------------------------
// Оцифровка документов
// ---------------------------------------------------------------------------

/** Опрашивает обе ветви — WIA и TWAIN — и отдаёт общий список устройств. */
export const scannerSupport = () => call<ScannerSupport>('scanner_support');

/** Спрашивает устройство, что оно умеет: разрешения, цветность, податчик. */
export const scannerCapabilities = (deviceId?: string) =>
  call<ScannerCapabilities>('scanner_capabilities', { deviceId });

export const selectScanner = (backend?: ScannerBackend) =>
  call<string | null>('scanner_select_device', { backend });

/**
 * Сканирует по заданию. Ход работы приходит событием `scan://progress`.
 *
 * Задание уходит в ту ветвь, метка которой стоит в идентификаторе устройства:
 * интерфейсу различать протоколы не нужно.
 */
export const scanStart = (request: ScanRequest) =>
  call<ScanReport>('scan_start', { request });

/**
 * Просит остановить сканирование.
 *
 * Остановка не мгновенная: прервать передачу можно только между листами или
 * изнутри обратного вызова драйвера.
 */
export const scanCancel = () => call<boolean>('scan_cancel');

export const onScanProgress = (handler: (progress: ScanProgress) => void) =>
  subscribe<ScanProgress>('scan://progress', handler);

/** Запасной путь: штатный диалог драйвера WIA складывает файлы в папку. */
export const scanDocuments = (deviceId?: string, outputDir?: string) =>
  call<ScanResult>('scan_documents', { deviceId, outputDir });

export const analyseScan = (path: string, previewSide?: number, mode?: DetectMode) =>
  call<PageAnalysis>('analyse_scan', { path, previewSide, mode });

/**
 * Определяет поворот листа.
 *
 * Отдельно от разбора снимка: второй шаг здесь — распознавание, и платить за
 * него на каждой странице, когда автовращение выключено, незачем.
 */
export const detectScanOrientation = (path: string) =>
  call<ScanOrientation>('detect_scan_orientation', { path });

/**
 * Увеличенная копия снимка — для лупы и зума в редакторе границ.
 *
 * Запрашивается один раз на страницу: дёргать ядро на каждое движение мыши
 * нельзя, очередь запросов растёт быстрее, чем разгребается.
 */
export const scanZoomImage = (path: string, maxSide?: number) =>
  call<string>('scan_zoom_image', { path, maxSide });

/** Снимок с фильтром в геометрии редактора границ — для шторки «до / после». */
export const scanFilteredFrame = (
  path: string,
  filter: ScanFilter,
  quad?: Quad | null,
  maxSide?: number,
  options?: ScanProcessOptions,
) => call<FilteredFrame>('scan_filtered_frame', { path, filter, quad, maxSide, options });

/** Притягивает угол, поставленный вручную, к ближайшему краю листа. */
export const snapScanCorner = (source: string, point: ScanPoint, radius?: number) =>
  call<ScanPoint>('snap_scan_corner', { source, point, radius });

export const previewScanPage = (
  page: ScanPage,
  options?: ScanProcessOptions,
  maxSide?: number,
) => call<PagePreview>('preview_scan_page', { page, options, maxSide });

export const exportScanPdf = (
  pages: ScanPage[],
  output: string,
  options?: ScanExportOptions,
) => call<OpOutcome>('export_scan_pdf', { pages, options, output });

export const exportScanImages = (
  pages: ScanPage[],
  outputDir: string,
  format?: string,
  options?: ScanExportOptions,
) => call<OpOutcome>('export_scan_images', { pages, options, outputDir, format });

// ---------------------------------------------------------------------------
// Менеджер моделей
// ---------------------------------------------------------------------------

/**
 * Каждая правка возвращает обновлённое окно целиком.
 *
 * Дело не в лени: список зависит не только от самой правки, но и от свободной
 * памяти, а она меняется сама по себе. Обновляя строку в состоянии React, мы
 * оставили бы рядом приговоры, посчитанные минуту назад.
 */
/**
 * Настройки ИИ: мастер-выключатель и место счёта.
 *
 * Отдельные команды, а не часть окна менеджера: переключатель нужен и когда
 * окно не открыто — перевод, распознавание и поиск границ должны знать о
 * нём сами.
 */
export const aiSettings = () => call<AiSettings>('ai_settings');

/** Записывает настройки ИИ и отдаёт то, что записалось. */
export const aiSetSettings = (settings: AiSettings) =>
  call<AiSettings>('ai_set_settings', { settings });

export const aiManagerView = (capability: AiCapability) =>
  call<AiManagerView>('ai_manager_view', { capability });

export const aiInstallModel = (id: string, capability: AiCapability) =>
  call<AiManagerView>('ai_install_model', { id, capability });

export const aiForgetModel = (id: string, capability: AiCapability) =>
  call<AiManagerView>('ai_forget_model', { id, capability });

/** `updateUrl` необязателен: без него обновления просто не проверяются. */
export const aiImportModelFile = (
  path: string,
  updateUrl: string | null,
  capability: AiCapability,
) => call<AiManagerView>('ai_import_model_file', { path, updateUrl, capability });

/** Спрашивает источники обновлений: один `HEAD` на модель. */
export const aiCheckUpdates = (capability: AiCapability) =>
  call<AiManagerView>('ai_check_updates', { capability });

/** Забирает новые веса. Прежний файл подменяется только после разбора. */
export const aiUpdateModel = (id: string, capability: AiCapability) =>
  call<AiManagerView>('ai_update_model', { id, capability });

export const aiSaveEndpoint = (endpoint: AiEndpointInput, capability: AiCapability) =>
  call<AiManagerView>('ai_save_endpoint', { endpoint, capability });

export const aiTestEndpoint = (id: string) =>
  call<AiEndpointCheck>('ai_test_endpoint', { id });

/** Проверяет службу из окна подключения настоящим запросом, не сохраняя её. */
export const aiTestConnection = (endpoint: AiEndpointInput) =>
  call<AiEndpointCheck>('ai_test_connection', { endpoint });

/** Служба для правки в окне подключения. Ключа в ответе нет. */
export const aiGetEndpoint = (id: string) =>
  call<AiEndpointPublic | null>('ai_get_endpoint', { id });

export const aiProbeLocalServers = () =>
  call<AiDiscoveredServer[]>('ai_probe_local_servers');

/**
 * Сохраняет ключ встроенного облачного переводчика в реестре ядра.
 *
 * Ключ уходит один раз и обратно не возвращается: в окне остаётся только
 * признак «ключ задан». Пустой ключ означает «забыть».
 */
export const aiSaveProviderKey = (
  provider: string,
  key: string | null,
  capability: AiCapability,
) => call<AiManagerView>('ai_save_provider_key', { provider, key, capability });

/** Пустой путь — вернуться к папке по умолчанию. Скачанное переезжает следом. */
export const aiSetModelsDir = (path: string | null, capability: AiCapability) =>
  call<AiStorageChange>('ai_set_models_dir', { path, capability });

export const onAiDownloadProgress = (handler: (progress: AiDownloadProgress) => void) =>
  subscribe<AiDownloadProgress>('ai://download-progress', handler);
