/**
 * Типы, зеркалящие структуры Rust-ядра.
 *
 * Правило: эти определения меняются только вместе с `src-tauri/src`. Все поля
 * приходят в camelCase — на стороне Rust за это отвечает
 * `#[serde(rename_all = "camelCase")]`.
 */

// ---------------------------------------------------------------------------
// Базовые
// ---------------------------------------------------------------------------

/** Ошибка ядра. Приходит как объект, а не строка, чтобы интерфейс мог
 *  реагировать по коду — например, показать окно ввода пароля. */
export interface CoreError {
  code:
    | 'PDF_STRUCTURE'
    | 'PDFIUM'
    | 'IO'
    | 'IMAGE'
    | 'ZIP'
    | 'PASSWORD_REQUIRED'
    | 'WRONG_PASSWORD'
    | 'TOOL_MISSING'
    /** Документ нельзя разобрать целиком: поток распаковывается в слишком большой объём. */
    | 'TOO_HEAVY'
    /** Человек остановил операцию сам: не сбой, а штатный исход. */
    | 'CANCELLED'
    | 'GENERIC';
  message: string;
}

/** Ссылка на исходный файл: путь, выборка страниц, пароль. */
export interface SourceRef {
  path: string;
  /** Диапазон вида `1-3,7`. Пусто — весь документ. */
  pages?: string | null;
  password?: string | null;
}

/** Результат операции, порождающей файлы. */
export interface OpOutcome {
  outputs: string[];
  pageCount: number;
  sizeBytes: number;
  totalSizeBytes: number;
  elapsedMs: number;
  notes: string[];
  /** Ограничения доступа не сохранены: документ переписан без них. */
  restrictionsDropped: boolean;
}

export interface BoxRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export type Anchor =
  | 'top-left'
  | 'top-center'
  | 'top-right'
  | 'middle-left'
  | 'center'
  | 'middle-right'
  | 'bottom-left'
  | 'bottom-center'
  | 'bottom-right';

export type FontFamily =
  | 'sans'
  | 'sans-bold'
  | 'sans-italic'
  | 'sans-bold-italic'
  | 'serif'
  | 'serif-bold'
  | 'serif-italic'
  | 'serif-bold-italic'
  | 'mono'
  | 'mono-bold'
  | 'mono-italic'
  | 'mono-bold-italic';

// ---------------------------------------------------------------------------
// Окружение
// ---------------------------------------------------------------------------

export interface ExternalTool {
  id: 'libreoffice' | 'chromium';
  name: string;
  purpose: string;
  found: boolean;
  path: string | null;
  downloadUrl: string;
}

/** Движок конвертации офисных документов. */
export type OfficeEngineId =
  | 'auto'
  | 'ms-office'
  | 'r7-office'
  | 'libreoffice'
  | 'wps'
  | 'my-office';

export interface OfficeEngineInfo {
  id: Exclude<OfficeEngineId, 'auto'>;
  name: string;
  /** Как вызывается: `com` — автоматизация, `cli` — командная строка, `none` — никак. */
  kind: 'com' | 'cli' | 'none';
  found: boolean;
  path: string | null;
  /** Умеет ли конвертировать без показа окон. */
  headless: boolean;
  note: string | null;
  downloadUrl: string;
}

/** Язык, для которого в системе есть распознаватель. */
export interface OcrLanguageInfo {
  tag: string;
  name: string;
}

export interface OcrEngineInfo {
  id: string;
  name: string;
  available: boolean;
  languages: OcrLanguageInfo[];
  hasRussian: boolean;
  /** Системный движок уверенность не сообщает — колонку показывать нечем. */
  reportsConfidence: boolean;
  maxImageDimension: number;
  hint: string;
  /** Все движки — для выбора в окне распознавания. */
  engines: OcrEngineOption[];
}

/** Движок распознавания: `windows` — системный, `ppocr` — PP-OCRv5 на ONNX. */
export type OcrEngineId = 'windows' | 'ppocr';

export interface OcrEngineOption {
  id: OcrEngineId;
  name: string;
  available: boolean;
  /** Двухбуквенные коды языков, которые движок готов читать сейчас. */
  languages: string[];
  reportsConfidence: boolean;
  /** Чего не хватает, если движок недоступен. */
  hint: string | null;
}

export interface AppEnvironment {
  version: string;
  pdfium: string;
  pdfiumReady: boolean;
  externalTools: ExternalTool[];
  officeEngines: OfficeEngineInfo[];
  ocr: OcrEngineInfo;
  cpuThreads: number;
  /** Имя учётной записи Windows — подпись примечаний по умолчанию. */
  userName: string | null;
}

/** Что программа знает об обновлении с GitHub. */
export interface UpdateInfo {
  /** Версия, что собрана в программе. */
  current: string;
  /** Версия последнего релиза на GitHub. */
  latest: string;
  /** Есть ли обновление. */
  available: boolean;
  /** Что нового в релизе — текст заметок. */
  notes: string;
  /** Страница релиза. */
  url: string;
  /** Имя файла установщика. */
  installer: string | null;
  /** Размер установщика, байты. */
  size: number | null;
}

/** Оформление Windows: тема и цвет акцента. */
export interface SystemTheme {
  /** `light` или `dark`. */
  theme: string;
  /** Акцент в виде `#rrggbb`; `null`, если прочесть не удалось. */
  accent: string | null;
}

export type SourceKind = 'pdf' | 'image' | 'office' | 'html' | 'djvu' | 'text' | 'book' | 'unknown';

export interface FileStat {
  path: string;
  name: string;
  sizeBytes: number;
  exists: boolean;
  kind: SourceKind;
}

// ---------------------------------------------------------------------------
// Чтение документа
// ---------------------------------------------------------------------------

export interface PageGeometry {
  number: number;
  widthPt: number;
  heightPt: number;
  rotation: number;
  /**
   * Есть ли текстовый слой. Если нет — страница отсканирована.
   * `null` — определить не удалось: страницу нельзя назвать ни сканом, ни
   * текстовой, и распознавать её поверх готового слоя нельзя.
   */
  hasText: boolean | null;
}

export interface DocumentInfo {
  path: string;
  fileName: string;
  sizeBytes: number;
  pageCount: number;
  pdfVersion: string;
  encrypted: boolean;
  title: string | null;
  author: string | null;
  subject: string | null;
  keywords: string | null;
  creator: string | null;
  producer: string | null;
  creationDate: string | null;
  modificationDate: string | null;
  hasFormFields: boolean;
  hasOutline: boolean;
  hasXmpMetadata: boolean;
  hasEmbeddedFiles: boolean;
  /**
   * Доля страниц без текста — подсказка «файл стоит распознать».
   * `null` — обход неполный: часть страниц не удалось разобрать, и процент
   * был бы неправдой.
   */
  scannedRatio: number | null;
  pages: PageGeometry[];
}

/**
 * Признак текстового слоя по страницам — ленивый ответ ядра.
 *
 * Открытие вкладки обходится одним PDFium, а разбор структуры документа,
 * нужный для этого признака, поднимается отдельным запросом.
 */
export interface TextLayerReport {
  /** `false` — структуру документа разобрать не удалось, признак неизвестен. */
  available: boolean;
  /** Признак по страницам: `true` — текст есть, `false` — скан, `null` — неизвестно. */
  pages: (boolean | null)[];
  /** Доля страниц без текста; `null` — обход неполный. */
  scannedRatio: number | null;
  hasXmpMetadata: boolean;
}

export interface OutlineNode {
  title: string;
  page: number | null;
  children: OutlineNode[];
}

export interface FormFieldInfo {
  name: string;
  value: string | null;
}

/** Вид поля интерактивной формы. */
export type FormFieldKind = 'text' | 'checkbox' | 'radio' | 'choice';

/** Поле формы для заполнения: рамка на странице, вид и параметры. */
export interface FormFieldDto {
  /** Номер объекта виджета: `"12 0"`. По нему значение уходит обратно в ядро. */
  id: string;
  /** Полное имя поля: `родитель.потомок`. */
  name: string;
  /** Номер страницы, начиная с нуля. */
  pageIndex: number;
  /** Рамка поля в координатах PDF: `[x0, y0, x1, y1]`. */
  rect: number[];
  fieldType: FormFieldKind;
  value: string;
  defaultValue: string;
  options: string[];
  readOnly: boolean;
  multiline: boolean;
  maxLen: number | null;
  /** Кегль из `/DA`; `0` — подбирается по высоте рамки. */
  fontSize: number;
  /** Имя состояния «включено» у флажка или переключателя. */
  exportValue: string;
}

/** Значение поля, уходящее в ядро. */
export interface FormValue {
  id: string;
  value: string;
}

// ---------------------------------------------------------------------------
// Организация
// ---------------------------------------------------------------------------

export interface MergeOptions {
  addBookmarks?: boolean;
}

export type SplitMode =
  | { mode: 'individual' }
  | { mode: 'every-n'; size: number }
  | { mode: 'ranges'; ranges: string[] }
  | { mode: 'after-pages'; pages: string };

export interface PagePlacement {
  /** Номер страницы в исходнике, 1-based. */
  source: number;
  /** Дополнительный поворот относительно исходного. */
  rotate?: number;
}

export type RotateMode = 'relative' | 'absolute';

/** Новый документ из пустых листов. По умолчанию — один лист A4. */
export interface BlankOptions {
  widthPt?: number;
  heightPt?: number;
  pages?: number;
}

/** Пустая страница и измерения, по которым её признали пустой. */
export interface BlankPageInfo {
  /** Номер страницы, начиная с единицы. */
  page: number;
  /** Доля тёмных пикселей внутри рамки анализа. */
  darkRatio: number;
  /** Стандартное отклонение яркости. */
  deviation: number;
}

// ---------------------------------------------------------------------------
// Оптимизация
// ---------------------------------------------------------------------------

export type CompressLevel = 'lossless' | 'balanced' | 'strong' | 'extreme';

export interface CompressOptions {
  level?: CompressLevel;
  targetDpi?: number | null;
  jpegQuality?: number | null;
  grayscale?: boolean;
  jbig2?: boolean;
  stripMetadata?: boolean;
  /** Выровнять бумагу к белому на страницах-сканах. */
  normalizeBackground?: boolean;
  /** Выровнять перекос страницы-скана. */
  deskew?: boolean;
}

export interface CompressReport {
  outcome: OpOutcome;
  originalSize: number;
  compressedSize: number;
  ratio: number;
  imagesProcessed: number;
  imagesSkipped: number;
  imagesBilevel: number;
}

/** Прогноз: сколько примерно будет весить файл после сжатия. */
export interface SizeForecast {
  /** Размер исходного файла. */
  originalSize: number;
  /** Ожидаемый размер результата. */
  estimatedSize: number;
  /** Картинок, которые по прогнозу пережмутся. */
  imagesReshaped: number;
  /** Картинок, которые останутся как есть. */
  imagesKept: number;
  /** Оценка приблизительная: точный размер узнать можно только сжав. */
  approximate: boolean;
}

/** Сжатие до целевого размера: «влезть в 1 МБ». */
export interface TargetCompressOptions {
  targetBytes: number;
  grayscale?: boolean;
  jbig2?: boolean;
  stripMetadata?: boolean;
}

export interface TargetCompressReport {
  outcome: OpOutcome;
  originalSize: number;
  compressedSize: number;
  ratio: number;
  targetBytes: number;
  /** `false` — достигнут минимум: меньше нельзя без потери текста. */
  targetReached: boolean;
  /** Сколько ступеней пришлось измерить. */
  stepsTried: number;
  /** Подобранное разрешение картинок; `null` — сжатие без потерь. */
  dpi: number | null;
  jpegQuality: number | null;
  lossless: boolean;
}

export interface RepairReport {
  outcome: OpOutcome;
  strategy: string;
  recoveredPages: number;
}

// ---------------------------------------------------------------------------
// Редактирование
// ---------------------------------------------------------------------------

export interface WatermarkOptions {
  text?: string | null;
  imagePath?: string | null;
  pages?: string | null;
  fontSize?: number;
  fontFamily?: string | null;
  color?: string;
  opacity?: number;
  rotation?: number;
  anchor?: Anchor;
  margin?: number;
  scale?: number;
  tile?: boolean;
  behind?: boolean;
}

export interface PageNumberOptions {
  pages?: string | null;
  /** `{n}` — номер, `{total}` — всего, `{roman}` — римская запись. */
  format?: string;
  startAt?: number;
  fontSize?: number;
  fontFamily?: string | null;
  color?: string;
  anchor?: Anchor;
  margin?: number;
}

export interface CropOptions {
  pages?: string | null;
  rect?: BoxRect | null;
  /**
   * Рамка так, как её нарисовали поверх страницы: пункты от левого верхнего
   * угла видимой страницы, ось Y вниз. Пересчёт в систему PDF делает ядро.
   */
  viewRect?: MarkupRect | null;
  /** Рамки по страницам — их даёт автоматическая обрезка. */
  pageRects?: PageViewRect[];
  marginLeft?: number;
  marginBottom?: number;
  marginRight?: number;
  marginTop?: number;
  /** Менять и физический размер листа, а не только область показа. */
  applyToMediaBox?: boolean;
}

export interface PageViewRect extends MarkupRect {
  page: number;
}

/** Параметры автоматического поиска полей. */
export interface AutoCropOptions {
  /** Порог «это уже не фон» по яркости, 0…255. */
  threshold?: number;
  /** Поле вокруг содержимого, пункты. */
  margin?: number;
  /** Одинаковые поля на всех страницах. */
  uniform?: boolean;
  /** Разрешение разбора, точек на дюйм. */
  dpi?: number;
}

/** Найденная рамка содержимого — в координатах интерфейса. */
export interface ContentBox {
  page: number;
  left: number;
  top: number;
  width: number;
  height: number;
  pageWidth: number;
  pageHeight: number;
  /** Нашлось ли содержимое: у пустой страницы рамка равна листу. */
  found: boolean;
}

export interface TextStamp {
  page: number;
  x: number;
  y: number;
  text: string;
  fontSize?: number;
  fontFamily?: string | null;
  color?: string;
  rotation?: number;
}

export type ShapeKind = 'rect' | 'ellipse' | 'line' | 'highlight';

export interface ShapeStamp {
  page: number;
  kind: ShapeKind;
  x: number;
  y: number;
  width: number;
  height: number;
  strokeColor?: string | null;
  fillColor?: string | null;
  lineWidth?: number;
  opacity?: number;
}

export interface ImageStamp {
  page: number;
  path: string;
  x: number;
  y: number;
  width: number;
  height?: number | null;
  rotation?: number;
  opacity?: number;
}

export interface StampSet {
  texts?: TextStamp[];
  shapes?: ShapeStamp[];
  images?: ImageStamp[];
}

// ---------------------------------------------------------------------------
// Нумерация Бейтса
// ---------------------------------------------------------------------------

export interface BatesOptions {
  prefix?: string;
  suffix?: string;
  start?: number;
  step?: number;
  digits?: number;
  anchor?: Anchor;
  margin?: number;
  fontSize?: number;
  fontFamily?: string | null;
  color?: string;
  background?: string | null;
  pages?: string | null;
  outputDir?: string | null;
  fileSuffix?: string;
}

export interface BatesAssignment {
  source: string;
  output: string;
  pagesStamped: number;
  firstLabel: string;
  lastLabel: string;
}

export interface BatesReport {
  outcome: OpOutcome;
  assignments: BatesAssignment[];
  nextNumber: number;
}

// ---------------------------------------------------------------------------
// Защита
// ---------------------------------------------------------------------------

export interface PermissionOptions {
  allowPrint?: boolean;
  allowHighQualityPrint?: boolean;
  allowCopy?: boolean;
  allowModify?: boolean;
  allowAnnotate?: boolean;
  allowFillForms?: boolean;
  allowAssemble?: boolean;
}

export type EncryptionAlgorithm = 'aes256' | 'aes128' | 'rc4-legacy';

export interface ProtectOptions {
  userPassword?: string;
  ownerPassword?: string;
  algorithm?: EncryptionAlgorithm;
  permissions?: PermissionOptions;
}

export interface ProtectionInfo {
  encrypted: boolean;
  needsPassword: boolean;
  opensWithEmptyPassword: boolean;
  algorithm: string | null;
  keyBits: number | null;
  permissions: PermissionOptions | null;
}

// ---------------------------------------------------------------------------
// Приватность
// ---------------------------------------------------------------------------

export type PiiPreset =
  | 'snils'
  | 'passport-ru'
  | 'inn'
  | 'email'
  | 'phone'
  | 'bank-card'
  | 'bank-account'
  | 'full-name-ru'
  | 'full-name-lat'
  | 'birth-date'
  | 'ip-address';

export interface PresetInfo {
  id: PiiPreset;
  label: string;
  pattern: string;
}

export type RedactMode = 'remove-objects' | 'rasterize';

export interface PageRectSelection extends BoxRect {
  page: number;
}

export interface RedactOptions {
  presets?: PiiPreset[];
  patterns?: string[];
  literals?: string[];
  caseSensitive?: boolean;
  rects?: PageRectSelection[];
  pages?: string | null;
  mode?: RedactMode;
  rasterDpi?: number;
  padding?: number;
  boxColor?: string | null;
  skipBoxes?: boolean;
}

/**
 * Рамка находки в координатах экрана: от левого верхнего угла страницы.
 *
 * Ядро считает рамки и в своих координатах (начало — левый нижний угол), и в
 * экранных: с поворотом `/Rotate` и от левого верхнего угла. На листе рисуют
 * вторые.
 */
export interface RedactionZone {
  left: number;
  top: number;
  width: number;
  height: number;
}

export interface RedactionHit {
  page: number;
  preview: string;
  source: string;
  rect: BoxRect;
  /** Где находка лежит на экране; `null` — посчитать нечем. */
  display: RedactionZone | null;
}

/** Находка вне листа: закладка, свойство, XMP, ссылка, примечание, вложение,
 *  дерево структуры. Совпавшее заменяется на «[скрыто]», а ссылка,
 *  примечание и вложение снимаются целиком (`removed`). */
export interface OffPageHit {
  place: string;
  page: number | null;
  preview: string;
  source: string;
  removed: boolean;
}

/** Предпросмотр анонимизации. `hits` — зоны на листе, в том числе поля
 *  формы, чьё значение видно на виджете. */
export interface RedactScan {
  hits: RedactionHit[];
  elsewhere: OffPageHit[];
}

export interface RedactReport {
  outcome: OpOutcome;
  hits: RedactionHit[];
  objectsRemoved: number;
  objectsRewritten: number;
  /** Объекты, заменённые растровой заплаткой: шрифт документа не смог
   *  перерисовать уцелевшие рядом с плашкой слова. */
  objectsPatched: number;
  pagesRasterized: number;
  /** Аннотации, задетые зонами: поверх плашки они остались бы видны, а их
   *  текст — в файле. */
  annotationsRemoved: number;
  /** Поля формы, ушедшие вместе с последним своим виджетом. */
  fieldsRemoved: number;
  /** Что нашлось и убрано вне листа. */
  elsewhere: OffPageHit[];
  /** Слова из закрытых мест, которые всё ещё встречаются в результате. */
  carryover: CarryoverHit[];
}

/** Слово, которое осталось на листе, хотя уже попадало под удаление:
 *  автопоиск мог не узнать имя в другой форме. */
export interface CarryoverHit {
  page: number;
  word: string;
}

export interface ShredderOptions {
  clearDocumentInfo?: boolean;
  clearXmp?: boolean;
  clearPieceInfo?: boolean;
  clearAttachments?: boolean;
  /** Скрытые сведения каталога: `/SpiderInfo` и вложения в `/Names`. */
  clearHiddenData?: boolean;
  /** Авторы, даты и темы примечаний. Текст самих примечаний остаётся. */
  clearAnnotationAuthors?: boolean;
  /** Удалить примечания и комментарии целиком — вместе с текстом. */
  removeAnnotations?: boolean;
  clearImageExif?: boolean;
  randomizeFileId?: boolean;
  clearStructureTree?: boolean;
  /** Закладки документа. */
  clearOutlines?: boolean;
}

export interface ShredderReport {
  outcome: OpOutcome;
  removed: string[];
}

export interface PrivacyAudit {
  documentInfo: [string, string][];
  hasXmp: boolean;
  hasPieceInfo: boolean;
  hasAttachments: boolean;
  hasOpenAction: boolean;
  annotationsWithAuthor: number;
  imagesWithExif: number;
  hasStructureTree: boolean;
}

// ---------------------------------------------------------------------------
// Конвертация
// ---------------------------------------------------------------------------

export type PagePreset = 'fit-image' | 'a4' | 'a3' | 'letter';
export type Orientation = 'auto' | 'portrait' | 'landscape';

export interface ImagesToPdfOptions {
  page?: PagePreset;
  orientation?: Orientation;
  margin?: number;
  assumedDpi?: number;
  jpegQuality?: number | null;
  maxDpi?: number | null;
}

export interface HtmlToPdfOptions {
  printBackground?: boolean;
  headerFooter?: boolean;
  waitMs?: number;
}

export interface TextToPdfOptions {
  fontSize?: number;
  fontFamily?: string | null;
  margin?: number;
  lineHeight?: number;
}

export type OutputImageFormat = 'png' | 'jpeg' | 'webp' | 'tiff';

export interface ToImagesOptions {
  pages?: string | null;
  format?: OutputImageFormat;
  dpi?: number;
  quality?: number;
  grayscale?: boolean;
}

export interface ToTextOptions {
  pages?: string | null;
  pageSeparators?: boolean;
}

export interface ToDocxOptions {
  pages?: string | null;
  detectHeadings?: boolean;
  mergeLines?: boolean;
}

export interface ToXlsxOptions {
  pages?: string | null;
  fallbackToText?: boolean;
}

export interface ToPptxOptions {
  pages?: string | null;
  dpi?: number;
}

export interface PdfaReport {
  outcome: OpOutcome;
  applied: string[];
  warnings: string[];
}

// ---------------------------------------------------------------------------
// Таблицы
// ---------------------------------------------------------------------------

export type ColumnKind = 'text' | 'number' | 'currency' | 'percent' | 'date';

export interface ColumnMeta {
  index: number;
  header: string;
  kind: ColumnKind;
  fillRatio: number;
}

export interface ExtractedTable {
  page: number;
  rect: BoxRect;
  /** `lattice` — по линиям, `stream` — по просветам. */
  method: string;
  columns: ColumnMeta[];
  headers: string[];
  rows: string[][];
  /** Разобранные числа: готовы к передаче в расчёты. */
  numeric: (number | null)[][];
  confidence: number;
  /** Минимум столбцов, с которым таблица прошла отбор. */
  minColumns: number;
  /** Минимум строк, с которым таблица прошла отбор. */
  minRows: number;
}

export interface TableOptions {
  pages?: string | null;
  area?: BoxRect | null;
  method?: string | null;
  firstRowIsHeader?: boolean;
  /** `null` — «Авто»: минимум подбирается по найденной сетке страницы. */
  minColumns?: number | null;
  minRows?: number | null;
}

export type TableFormat = 'csv' | 'json' | 'numeric-json';

export interface TableExportReport {
  outputs: string[];
  tablesFound: number;
  elapsedMs: number;
}

// ---------------------------------------------------------------------------
// Сравнение
// ---------------------------------------------------------------------------

export type PageStatus = 'identical' | 'modified' | 'added' | 'removed';

export interface DiffMark {
  rect: BoxRect;
  text: string;
}

export interface PageDiff {
  oldPage: number | null;
  newPage: number | null;
  status: PageStatus;
  added: DiffMark[];
  removed: DiffMark[];
  pixelChangeRatio: number;
  textSimilarity: number;
  visualRegions: BoxRect[];
  overlayDataUrl: string | null;
}

export interface DiffReport {
  pages: PageDiff[];
  pagesIdentical: number;
  pagesModified: number;
  pagesAdded: number;
  pagesRemoved: number;
  wordsAdded: number;
  wordsRemoved: number;
  overallSimilarity: number;
  elapsedMs: number;
}

export interface DiffOptions {
  visual?: boolean;
  dpi?: number;
  pixelThreshold?: number;
  ignoreCase?: boolean;
  ignoreWhitespace?: boolean;
  buildOverlay?: boolean;
}

// ---------------------------------------------------------------------------
// Распознавание
// ---------------------------------------------------------------------------

export interface OcrOptions {
  pages?: string | null;
  /** Тег языка BCP-47 (`ru`, `en-US`) либо `auto`. */
  language?: string;
  dpi?: number;
  skipPagesWithText?: boolean;
  preprocess?: boolean;
  /** Выправлять наклон страницы перед распознаванием. */
  deskew?: boolean;
  /**
   * Выбеливать цветные чернила — печати, штампы, цветные подписи.
   * По умолчанию выключено: цветной текст самого документа выбелится тоже.
   */
  dropColor?: boolean;
  /** Движок: `auto` — системный, если у него есть язык, иначе PP-OCR. */
  engine?: 'auto' | OcrEngineId;
}

export interface OcrPageResult {
  page: number;
  text: string;
  words: number;
  skipped: boolean;
  /** Средняя уверенность слов, 0…1. `null` — движок её не сообщает. */
  confidence: number | null;
}

export interface OcrReport {
  outcome: OpOutcome | null;
  pages: OcrPageResult[];
  text: string;
  language: string | null;
  /** Какой движок распознавал. */
  engine: OcrEngineId;
  elapsedMs: number;
}

/**
 * Текст, распознанный в прямоугольнике страницы: рамка блока, который нельзя
 * прочесть, — картинка страницы читается всегда.
 */
export interface OcrRegionText {
  /** Текст с переводами строк. */
  text: string;
  /** Сколько слов распознано. */
  words: number;
  /** Какой движок распознавал. */
  engine: string;
  /** Язык, на котором работал движок. */
  language: string | null;
  /** Средняя уверенность слов, 0…1. `null` — движок её не сообщает. */
  confidence: number | null;
}

/** Слово текстового слоя: координаты в пунктах от левого верхнего угла. */
export interface TextWordBox {
  text: string;
  left: number;
  top: number;
  width: number;
  height: number;
  /**
   * Верх и высота по чернилам: подсветка ложится на сам глиф, а не на всю
   * высоту строки.
   *
   * null — движок чернил не дал, подсветка идёт по высоте строки.
   */
  inkTop: number | null;
  inkHeight: number | null;
  /**
   * Кегль шрифта слова — в пунктах.
   *
   * Отдельно от рамки: рамка слова выше кегля (в ней и выносные элементы),
   * и слой, который набирает это слово своим шрифтом, должен знать именно
   * кегль. По рамке буквы сели бы на треть ниже настоящих, и верхний край
   * слова заезжал бы на строку выше.
   */
  fontSize: number;
  /**
   * Ячейка таблицы, в которой стоит слово.
   *
   * Пусто, если слово не в таблице. По ячейке слой собирает контейнер:
   * слова одной ячейки идут подряд, а курсор в пустом поле ячейки не
   * проваливается в строку под ней.
   */
  tableCell?: TableCellRef | null;
}

/** Строка текстового слоя: координаты в пунктах от левого верхнего угла. */
export interface TextLineBox {
  text: string;
  left: number;
  top: number;
  width: number;
  height: number;
  /** Слова строки слева направо — в том же порядке, что и в `text`. */
  words: TextWordBox[];
}

/**
 * Рамка прямоугольника в координатах страницы: от левого верхнего угла.
 */
export interface CellBox {
  left: number;
  top: number;
  width: number;
  height: number;
}

/**
 * Ячейка таблицы: где она стоит и в какой сетке.
 *
 * Номер таблицы — с единицы; строка и столбец — индексы в сетке ячеек.
 */
export interface TableCellRef {
  tableId: number;
  row: number;
  col: number;
  /** Рамка ячейки — в тех же координатах, что и слова слоя. */
  bbox: CellBox;
}

/**
 * Границы колонки страницы.
 *
 * Нужны, чтобы подогнать масштаб под ширину колонки и центрировать её: на
 * двухколоночных статьях «по ширине страницы» текст слишком мелкий, а при
 * ручном зуме приходится двигать горизонтальную прокрутку.
 */
export interface PageColumnBox {
  left: number;
  top: number;
  width: number;
  height: number;
}

/**
 * Цвет в долях единицы.
 */
export interface Rgb {
  r: number;
  g: number;
  b: number;
}

/**
 * Заливка страницы: прямоугольник фона из потока содержимого.
 *
 * По ней видно, где таблица: такие места читаются построчно, а не по колонкам.
 */
export interface PageFillBox {
  left: number;
  top: number;
  width: number;
  height: number;
  /** Цвет заливки. */
  color: Rgb;
}

export interface PageTextLayer {
  page: number;
  widthPt: number;
  heightPt: number;
  rotation: number;
  lines: TextLineBox[];
  /** Границы колонок страницы. */
  columns: PageColumnBox[];
  /** Ссылки страницы: записанные в файл и угаданные по тексту. */
  links: PageLinkBox[];
  /** Упоминания целей: «Table 4», «Figure 2», «[128]». */
  mentions: MentionBox[];
  /** Заливки страницы: прямоугольники фона из потока содержимого. */
  fills: PageFillBox[];
}

/**
 * Прямоугольник в пунктах от левого верхнего угла видимой страницы.
 *
 * Та же система координат, что у слов текстового слоя: подсветка ложится
 * на напечатанный текст, а не рядом с ним.
 */
export interface SearchRect {
  left: number;
  top: number;
  width: number;
  height: number;
}

/**
 * Найденное место: рамки найденного текста.
 */
export interface SearchHit {
  /** Страница, где нашли. */
  page: number;
  /**
   * Рамки совпадения.
   *
   * Обычно рамка одна, но совпадение может перейти со строки на строку —
   * тогда их несколько, и подсветка идёт по обеим строкам.
   */
  rects: SearchRect[];
}

/**
 * Итог поиска по документу.
 *
 * `hits` идут по страницам, сверху вниз: так их и видит человек — сначала
 * верх документа, потом низ.
 */
export interface SearchResult {
  hits: SearchHit[];
  /** Страницы, где что-то нашлось, — по возрастанию. */
  pages: number[];
  /** Сколько совпадений всего. */
  total: number;
  /** Сколько миллисекунд занял поиск. */
  elapsedMs: number;
  /** Совпадений больше, чем отдано: список обрезан. */
  truncated: boolean;
  /**
   * Номер поиска: по нему поиск продолжается.
   *
   * `0` — разовый поиск, продолжать нечего.
   */
  id: number;
  /**
   * Документ просмотрен целиком.
   *
   * `false` — поиск ещё идёт и совпадения прибудут: запрос продолжают тем же
   * номером, и находки показывают по мере того, как их находят.
   */
  done: boolean;
}

/** Что за цель упомянуто в тексте. */
export type MentionKind = 'table' | 'figure' | 'section' | 'appendix' | 'reference';

/**
 * Упоминание цели на странице.
 *
 * Координаты — в пунктах от левого верхнего угла видимой страницы, как и
 * остальные рамки текстового слоя.
 */
export interface MentionBox {
  kind: MentionKind;
  /** Номер цели: «4», «2A», «3.2», «128». */
  number: string;
  /** Как это выглядит в тексте: «Table 4». */
  label: string;
  page: number;
  left: number;
  top: number;
  width: number;
  height: number;
  /** Целевая страница — если её удалось узнать по ссылке в файле. */
  targetPage?: number | null;
}

/**
 * Цель документа: заголовок таблицы, рисунка или приложения.
 *
 * Из него сложится рамка превью: от заголовка до конца блока и по ширине
 * полосы, в которой цель стоит.
 */
export interface HeadingBox {
  kind: MentionKind;
  number: string;
  label: string;
  /** Заголовок цели целиком: «Table 4. Baseline characteristics…». */
  title: string;
  page: number;
  left: number;
  top: number;
  width: number;
  height: number;
  /** Низ блока цели — до конца таблицы или рисунка. */
  blockBottom: number;
  /** Полоса, в которой стоит цель: колонка или вся страница. */
  bandLeft: number;
  bandRight: number;
  /** Рамка самого рисунка — если под подписью есть картинка. */
  image?: ImageBox | null;
}

/**
 * Рамка рисунка на странице.
 *
 * Координаты — в пунктах от левого верхнего угла видимой страницы, как и
 * остальные рамки текстового слоя.
 */
export interface ImageBox {
  left: number;
  top: number;
  width: number;
  height: number;
}

/**
 * Сокращение и его расшифровка.
 *
 * Расшифровка найдена в тексте самой статьи — из того же файла, который
 * читают.
 */
export interface GlossaryEntry {
  /** Сокращение: «HFrEF». */
  abbr: string;
  /** Расшифровка: «heart failure with reduced ejection fraction». */
  definition: string;
  /** Страница, на которой расшифровка найдена. */
  page: number;
}

/**
 * QR-код, найденный на странице.
 *
 * Рамка задана в **долях листа**: `0` — левая кромка, `1` — правая. Так она
 * не зависит от того, каким размером картинка лежит на экране, и не требует
 * пересчёта при смене масштаба.
 */
export interface QrCodeHit {
  /** Левый край, доля ширины листа. */
  x: number;
  /** Верхний край, доля высоты листа. */
  y: number;
  /** Ширина, доля ширины листа. */
  width: number;
  /** Высота, доля высоты листа. */
  height: number;
  /** Что зашито в код. */
  value: string;
}

/**
 * Ссылка, которая ставится по контуру найденного кода.
 *
 * Рамка — в пунктах от левого верхнего угла страницы: тех же координатах, в
 * которых пишутся все аннотации документа.
 */
export interface QrLinkItem {
  /** Страница, с единицы. */
  page: number;
  /** Рамка ссылки. */
  rect: MarkupRect;
  /** Адрес, который открывает ссылка. */
  uri: string;
}

/**
 * Куда ведёт ссылка: адрес или страница этого же документа.
 *
 * У страницы может быть точка — назначение умеет указывать на конкретное
 * место (рисунок, таблицу, строку). Точка — в пунктах от верхнего края
 * страницы; без неё страница открывается с начала.
 */
export type LinkTarget =
  | { kind: 'uri'; uri: string }
  | { kind: 'page'; page: number; top?: number | null };
/** Ссылка на странице — в тех же координатах, что строки текстового слоя. */
export interface PageLinkBox {
  left: number;
  top: number;
  width: number;
  height: number;
  target: LinkTarget;
  /** Записана в файл аннотацией. Угаданную по тексту удалять нечего. */
  stored: boolean;
}

/** Установленная гарнитура: какие начертания у неё есть. */
export interface SystemFontFamily {
  name: string;
  bold: boolean;
  italic: boolean;
}

export interface AutolinkReport {
  outcome: OpOutcome;
  /** Сколько ссылок поставлено. */
  added: number;
}

// ---------------------------------------------------------------------------
// Печать
// ---------------------------------------------------------------------------

export interface PrinterInfo {
  name: string;
  isDefault: boolean;
}

/** Лист, выбранный у принтера сейчас. */
export interface PaperInfo {
  name: string;
  widthMm: number;
  heightMm: number;
  landscape: boolean;
}

export type PrintOrientation = 'auto' | 'portrait' | 'landscape';
/** `fit` — вписать в лист, `actual` — фактический размер. */
export type PrintScale = 'fit' | 'actual';
/**
 * Двусторонняя печать: переплёт по длинному или короткому краю **бумаги** —
 * при любой ориентации листа.
 */
export type PrintDuplex = 'simplex' | 'long-edge' | 'short-edge';

/**
 * Поля листа в миллиметрах — от края бумаги внутрь.
 *
 * Вычитаются из области, до которой дотягивается принтер: та уже меньше
 * бумаги на ширину, до которой не дотягивается механика.
 */
export interface PrintMargins {
  /** Поле сверху, мм. */
  top: number;
  /** Поле справа, мм. */
  right: number;
  /** Поле снизу, мм. */
  bottom: number;
  /** Поле слева, мм. */
  left: number;
}

export interface PrintOptions {
  /** Пусто — принтер по умолчанию. */
  printer?: string | null;
  /** Пусто — весь документ. */
  pages?: string | null;
  copies?: number;
  orientation?: PrintOrientation;
  scale?: PrintScale;
  grayscale?: boolean;
  duplex?: PrintDuplex;
  /** 1, 2 или 4 страницы на листе. */
  pagesPerSheet?: number;
  /** Поля листа в миллиметрах. Пусто — по всей области принтера. */
  margins?: PrintMargins | null;
  /**
   * Масштаб в процентах от фактического размера: 100 — один к одному.
   *
   * Сильнее `scale`: «вписать» и «фактический» — два крайних случая,
   * процент — промежуток между ними.
   */
  scalePercent?: number | null;
  /** Куда писать, если принтер печатает в файл. */
  outputFile?: string | null;
  /** Код формата листа. Пусто — как настроено у принтера. */
  paper?: number | null;
  /** Лоток подачи. */
  bin?: number | null;
  /** Тип носителя: обычная бумага, плёнка, фотобумага. */
  mediaType?: number | null;
  /** Разрешение печати, точек на дюйм. */
  dpi?: number | null;
  /** Раскладывать копии по экземплярам. */
  collate?: boolean;
  /** `DEVMODE` из окна свойств принтера, base64; носится не разбирая. */
  deviceMode?: string | null;
}

/** Что принял драйвер в окне свойств принтера. */
export interface PrinterSetup {
  printer: string;
  /** Отдаётся обратно в `PrintOptions.deviceMode`. */
  deviceMode: string;
  duplex: PrintDuplex;
  grayscale: boolean;
  paper: PaperInfo;
}

/** Один вариант из перечня драйвера: лист, лоток или тип носителя. */
export interface PrinterOption {
  /** Код, которым оперирует драйвер. */
  code: number;
  name: string;
  /** Размер листа в миллиметрах — только у бумаги. */
  sizeMm?: [number, number] | null;
}

/** Всё, что умеет конкретный принтер. Спрошено у его драйвера. */
export interface PrinterCapabilities {
  printer: string;
  papers: PrinterOption[];
  bins: PrinterOption[];
  mediaTypes: PrinterOption[];
  /** Пары «точек по горизонтали, точек по вертикали». */
  resolutions: [number, number][];
  maxCopies: number;
  hasDuplex: boolean;
  hasCollate: boolean;
  isColour: boolean;
  currentPaper: number;
  currentBin: number;
  notes: string[];
}

export interface PrintReport {
  printer: string;
  pages: number;
  sheets: number;
  ms: number;
  /** Время печати по этапам, в миллисекундах. */
  stages: PrintStages;
  /** Двусторонняя печать, как её записал драйвер в задание. */
  duplex: PrintDuplex;
  /** Чего принтер не умеет — например, двусторонней печати. */
  notes: string[];
}

/**
 * Время печати по этапам.
 *
 * Без разбивки видно только «всё вместе», а тратить время приходится
 * вслепую. Отдельно стоит время открытия принтера: на сетевом принтере
 * соединение с аппаратом поднимается десятки секунд.
 */
export interface PrintStages {
  /** Ожидание мьютекса PDFium и открытие документа. */
  prepareMs: number;
  /** Открытие принтера и начало задания. */
  openMs: number;
  /** Отрисовка страниц в контекст принтера. */
  renderMs: number;
  /** Передача задания в спулер. */
  spoolMs: number;
}

// ---------------------------------------------------------------------------
// Отправка наружу
// ---------------------------------------------------------------------------

/** Каким способом документ ушёл наружу. */
export type ShareMethod = 'system' | 'mail';

export interface ShareOutcome {
  method: ShareMethod;
  /** Пояснение, когда пришлось отступить с системного окна на почту. */
  note: string | null;
}

// ---------------------------------------------------------------------------
// Разметка
// ---------------------------------------------------------------------------

export type MarkupKind =
  | 'highlight'
  | 'underline'
  | 'strikeout'
  | 'note'
  | 'ink'
  | 'redact'
  | 'rect'
  | 'ellipse';

/** Прямоугольник в координатах страницы: начало — левый верхний угол, пункты. */
export interface MarkupRect {
  left: number;
  top: number;
  width: number;
  height: number;
}

export interface MarkupPoint {
  x: number;
  y: number;
}

export interface MarkupPayload {
  kind: MarkupKind;
  page: number;
  /**
   * Идентификатор элемента — метка записанного потока.
   *
   * По ней разметку можно снять потом: ластик убирает и то, что уже лежит в
   * файле. Без метки поток неотличим от исходного содержимого страницы.
   */
  id?: string | null;
  rects: MarkupRect[];
  strokes: MarkupPoint[][];
  /** Для заметки это цвет подложки. */
  color: string;
  width: number;
  /** Цвет заливки фигуры; `transparent` — без заливки. */
  fill?: string | null;
  text?: string | null;
  fontSize?: number | null;
  /** Цвет букв заметки. */
  textColor?: string | null;
  /** Начертание заметки: `sans`, `serif-bold`, `mono-bold-italic` и прочие. */
  fontFamily?: string | null;
  /** Выравнивание строк заметки. */
  align?: 'left' | 'center' | 'right' | null;
  /** Межстрочный интервал долями кегля. */
  lineHeight?: number | null;
}

/** Метка записанного элемента разметки: страница и идентификатор. */
export interface MarkupMark {
  page: number;
  id: string;
}

export interface MarkupReport {
  outcome: OpOutcome;
  applied: number;
  /** Сколько текстовых объектов убрано цензурированием. */
  textRemoved: number;
  /** Аннотации под плашками цензуры. */
  annotationsRemoved: number;
  /** Поля формы под плашками — вместе со значением. */
  fieldsRemoved: number;
}

// ---------------------------------------------------------------------------
// Редактор (`editor/*` в ядре)
// ---------------------------------------------------------------------------

/**
 * Прямоугольник в координатах интерфейса: пункты, начало — левый верхний угол
 * **видимой** страницы (с учётом поворота), ось Y вниз.
 */
export interface ViewRect {
  left: number;
  top: number;
  width: number;
  height: number;
}

/** Выравнивание строк; `justify` — по формату, последняя строка абзаца слева. */
export type TextAlign = 'left' | 'center' | 'right' | 'justify';

/** Картинка из ресурсов страницы. */
export interface PageImage {
  /** Имя ресурса (`Im1`, `X12`…): по нему картинку и заменяют. */
  name: string;
  width: number;
  height: number;
  colorSpace: string | null;
  bitsPerComponent: number | null;
  filters: string[];
  encodedBytes: number;
  hasMask: boolean;
  /** На скольких страницах документа рисуется этот же объект. */
  pagesUsing: number;
  /** Где нарисована на этой странице. Пусто — внутри формы или поток не разобран. */
  placements: ViewRect[];
  /** Как стоит в каждом из этих мест — для рамки с ручками. */
  shapes: ImageShape[];
}

/** Как картинка стоит на листе: середина, стороны, поворот, отражение. */
export interface ImageShape {
  /** Середина — в координатах интерфейса, пункты. */
  centerX: number;
  centerY: number;
  /** Стороны самой картинки (не охватывающей рамки), пункты. */
  width: number;
  height: number;
  /** По часовой стрелке на экране, градусы. */
  rotation: number;
  /** Отражена слева направо (до поворота). */
  flipped: boolean;
}

/** Поставить одно место картинки так, как задано. */
export interface ImageTransform {
  page: number;
  name: string;
  /** Номер в `PageImage.placements`. */
  placement: number;
  shape: ImageShape;
}

/** Как вписать картинку других пропорций в прежнюю рамку. */
export type ImageFit = 'contain' | 'cover' | 'stretch';

/** `page` — только эта страница; `document` — везде, где рисуется тот же объект. */
export type ReplaceScope = 'page' | 'document';

export interface ImageReplacement {
  page: number;
  name: string;
  imagePath: string;
  fit?: ImageFit;
  scope?: ReplaceScope;
}

/** Новая картинка в рамке на листе. */
export interface ImageInsertion {
  page: number;
  /** Рамка в координатах интерфейса; с пропорциями — предел, картинка по центру. */
  rect: ViewRect;
  imagePath: string;
  keepAspect?: boolean;
}

export interface InsertReport {
  outcome: OpOutcome;
  name: string;
  /** Где картинка встала. */
  rect: ViewRect;
  width: number;
  height: number;
}

/** Снять картинку: одно место (`placements[i]`) или все. */
export interface ImageRemoval {
  page: number;
  name: string;
  placement?: number | null;
}

export interface RemoveReport {
  outcome: OpOutcome;
  removed: number;
  /** Страница её больше не рисует — имя снято из ресурсов, байтов в файле нет. */
  dropped: boolean;
}

/** Сохранить картинку в файл; формат — по расширению `.jpg`, `.png`, `.jp2`. */
export interface ImageExtraction {
  page: number;
  name: string;
  output: string;
}

export interface ExtractReport {
  outcome: OpOutcome;
  width: number;
  height: number;
  /** Сжатые байты ушли в файл как есть, без пересжатия. */
  verbatim: boolean;
}

export interface ReplaceReport {
  outcome: OpOutcome;
  name: string;
  width: number;
  height: number;
  colorSpace: string | null;
  filter: string | null;
  /** Пропорции разошлись — картинка вписана в прежнюю рамку через форму. */
  framed: boolean;
  /** На скольких других страницах осталась прежняя картинка. */
  untouchedPages: number;
}

/** Аннотация `/FreeText`: блок текста поверх страницы, содержимое не трогается. */
export interface TextBoxAnnotation {
  page: number;
  rect: ViewRect;
  text: string;
  /** `Times New Roman|bold` или обобщённая гарнитура `serif-bold`. По умолчанию `sans`. */
  fontFamily?: string;
  /** По умолчанию 12. */
  fontSize?: number;
  /** Межстрочный интервал долями кегля, по умолчанию 1.2. */
  lineSpacing?: number;
  align?: TextAlign;
  /** Цвет букв, по умолчанию `#000000`. */
  color?: string;
  /** Подложка; нет — прозрачный фон. */
  background?: string | null;
  borderColor?: string | null;
  borderWidth?: number;
  opacity?: number;
}

/** Аннотация `/Square`. */
export interface RectangleAnnotation {
  page: number;
  rect: ViewRect;
  /** Цвет рамки, по умолчанию `#d32f2f`; явный `null` — без рамки. */
  strokeColor?: string | null;
  fillColor?: string | null;
  /** По умолчанию 1.5. */
  lineWidth?: number;
  opacity?: number;
}

export interface AnnotationSet {
  textBoxes?: TextBoxAnnotation[];
  rectangles?: RectangleAnnotation[];
}

export interface AnnotationReport {
  outcome: OpOutcome;
  added: number;
  /** `/NM` добавленных: сперва текстовые блоки, потом прямоугольники. */
  names: string[];
  /** Номера текстовых блоков (с нуля), чей текст не уместился в рамку. */
  clipped: number[];
}

/**
 * Поток содержимого страницы.
 *
 * `text` — байты потока в Latin-1: байт `n` — символ U+00nn, так что строка
 * возвращается в ядро без потерь, а символ дальше U+00FF ядро отвергнет.
 * Через `<textarea>` её пропускать нельзя: он заменяет `\r` на `\n`, а `\r`
 * бывает внутри двоичных данных встроенных картинок и строк `( )`.
 */
export interface PageContent {
  page: number;
  text: string;
  streams: number;
  filters: string[];
  encodedBytes: number;
  decodedBytes: number;
  /** Например, что Flate распакован не до конца — хвост при записи пропадёт. */
  warnings: string[];
}

export interface ContentReport {
  outcome: OpOutcome;
  decodedBytes: number;
  encodedBytes: number;
  warnings: string[];
}

/**
 * Показ текста на странице — оператор `Tj`/`TJ`/`'`/`"`. Строку документа
 * генераторы режут как угодно: показом бывает строка, слово или буква.
 */
export interface TextRun {
  /** Номер показа на странице по порядку потока: по нему показ и заменяют. */
  index: number;
  /** Текст показа; пустой, если шрифт прочесть нельзя (`editable: false`). */
  text: string;
  rect: ViewRect | null;
  /** Имя шрифта без метки подмножества. */
  font: string;
  /** Кегль на бумаге, с учётом масштаба матриц. */
  fontSize: number;
  /** Цвет заливки `#rrggbb`; `null` — узор или незнакомое цветовое пространство. */
  color: string | null;
  editable: boolean;
  embedded: boolean;
}

export interface TextEdit {
  page: number;
  /** `TextRun.index`. */
  index: number;
  /** Текст показа, который видел человек: изменилась страница — правка отвергается. */
  expected: string;
  text: string;
  /** Шрифт на случай, когда шрифтом документа не выйдет; по умолчанию — похожий по имени. */
  fontFamily?: string | null;
}

/** `same-font` — заменена только строка; `new-font` — набрано своим шрифтом. */
export type EditMethod = 'same-font' | 'new-font';

export interface TextEditReport {
  outcome: OpOutcome;
  method: EditMethod;
  /**
   * Сколько копий того же текста заменено вместе с показом: «ложный
   * полужирный» рисует строку дважды.
   */
  copies: number;
  /**
   * Сколько невидимых фрагментов слоя распознавания снято из-под показа:
   * их текст с печатным обычно не совпадает, а старое слово находилось бы
   * поиском.
   */
  removed: number;
}

/**
 * Строка текста страницы — показы, собранные той же группировкой, что у
 * текстового слоя (`editor_list_lines`). Строку правят целиком, а ядро
 * переписывает только показы, в которые попала разница.
 */
export interface TextLineItem {
  /** Номер строки на странице: по нему строку и заменяют. */
  index: number;
  /** Текст строки — так же, как его читает текстовый слой. */
  text: string;
  rect: ViewRect;
  /** Номер абзаца в `PageLines.paragraphs`. */
  paragraph: number;
  /** Шрифт первого показа строки — без метки подмножества. */
  font: string;
  /** Кегль на бумаге первого показа строки. */
  fontSize: number;
  color: string | null;
  /** Куда идёт строка на экране, градусы против часовой: 0 — как обычно. */
  angle: number;
  /** Справа налево: такую строку ядро переписывает целиком своим шрифтом. */
  rtl: boolean;
  /** `TextRun.index` показов строки в порядке чтения. */
  fragments: number[];
  /** Шрифты всех показов прочитаны — строку можно заменить. */
  editable: boolean;
}

/** Абзац: строки, которые продолжают друг друга. */
export interface TextParagraph {
  index: number;
  /** Номера строк сверху вниз. */
  lines: number[];
  rect: ViewRect;
  /** Строки через пробел. */
  text: string;
}

export interface PageLines {
  page: number;
  lines: TextLineItem[];
  paragraphs: TextParagraph[];
}

export interface LineEdit {
  page: number;
  /** `TextLineItem.index`. */
  line: number;
  /** Текст строки, который видел человек: изменилась страница — правка отвергается. */
  expected: string;
  /** Новый текст строки, без переводов строки. */
  text: string;
  /** Шрифт на случай, когда шрифтом документа не выйдет; по умолчанию — похожий по имени. */
  fontFamily?: string | null;
  /** Новое оформление: строка переписывается целиком этим шрифтом, кеглем и цветом. */
  style?: LineStyle | null;
}

/** Оформление строки целиком — как «Шрифт» в текстовом редакторе. */
export interface LineStyle {
  /** Имя для ядра: `serif-bold` или `Calibri|bold|italic`. */
  fontFamily: string;
  /** Кегль на бумаге, пункты; пусто — прежний. */
  fontSize?: number | null;
  /** `#rrggbb`; пусто — прежний. */
  color?: string | null;
}

export interface LineEditReport {
  outcome: OpOutcome;
  method: EditMethod;
  /** Сколько показов строки переписано или снято. */
  changed: number;
  /** Скольким показам после правки дописан сдвиг на разницу ширин. */
  shifted: number;
  /** Сколько копий («ложный полужирный») переписано вслед за строкой. */
  copies: number;
  /** Сколько невидимых показов слоя распознавания снято. */
  removed: number;
}

/** Поиск и замена текста: что искать и на что менять. */
export interface TextReplace {
  /** Страница; 0 — весь документ. */
  page: number;
  /** Что искать. */
  find: string;
  /** На что менять. */
  replace: string;
  /** Учитывать регистр. */
  caseSensitive?: boolean;
  /** Заменять все совпадения в строке, а не только первое. */
  all?: boolean;
}

/** Итог поиска и замены. */
export interface TextReplaceReport {
  outcome: OpOutcome;
  /** Сколько совпадений нашлось. */
  found: number;
  /** Сколько совпадений заменено. */
  replaced: number;
  /** Сколько совпадений осталось: строку не удалось переписать. */
  skipped: number;
  /** Страницы, где нашлись совпадения. */
  pages: number[];
}

// ---------------------------------------------------------------------------
// Абзацные рамки редактора
// ---------------------------------------------------------------------------

/** Что за рамка текста. */
export type FrameKind = 'paragraph' | 'table-cell' | 'callout-line' | 'single-line';

/**
 * Границы колонки или ячейки, внутри которой лежит абзац: к ним прилипают
 * края рамки при перетаскивании и ресайзе.
 */
export interface ColumnBounds {
  left: number;
  right: number;
}

/** Прогон текста внутри рамки: текст и его оформление. */
export interface InlineSpan {
  text: string;
  /** Имя шрифта, каким прогон набран в документе. */
  font: string;
  /** Кегль на бумаге, пункты. */
  size: number;
  bold: boolean;
  italic: boolean;
  superscript: boolean;
  subscript: boolean;
  /** Цвет букв `#rrggbb`. */
  color: string;
  /** Смещение базовой линии относительно строки, пункты: вверх — плюс. */
  rise: number;
  /** Подчёркивание прогона: под текстом рисуется тонкая линия. */
  underline: boolean;
  /**
   * Точное имя ресурса шрифта в `/Resources → /Font` страницы (`F1`, `C2_0`):
   * по нему правка возвращает текст тому же шрифту, не встраивая дубликат.
   * Пусто — шрифт неизвестен (новый текст поверх страницы).
   */
  fontResourceName?: number[];
  /**
   * Номер объекта словаря шрифта; `null` — шрифт лежит в ресурсах страницы
   * прямо словарём, а не ссылкой.
   */
  fontObjectId?: [number, number] | null;
  /** Значение оператора `Tz` на прогоне, проценты (100 — без сжатия). */
  originalHorizontalScale?: number;
  /** `Tc` на прогоне: разрядка. */
  originalCharSpacing?: number;
  /** `Tw` на прогоне: дополнительный шаг пробела. */
  originalWordSpacing?: number;
}

/**
 * Редактируемая рамка текста страницы: абзац колонки, ячейка таблицы, строка
 * плашки или одна физическая строка (режим «Строка»).
 */
export interface TextFrameInfo {
  /** Уникальный идентификатор рамки на странице: по нему ядро её переписывает. */
  id: string;
  kind: FrameKind;
  /** Рамка по чернилам, в координатах интерфейса. */
  bbox: ViewRect;
  columnBounds: ColumnBounds;
  /** Выравнивание, определённое по геометрии исходных строк. */
  alignment: TextAlign;
  /** Отступ первой строки абзаца («красная строка»), пункты. */
  indent: number;
  /** Медианное расстояние между базовыми линиями соседних строк абзаца. */
  lineHeight: number;
  /** Прогоны текста с оформлением. */
  spans: InlineSpan[];
  /** Рамки ниже в той же колонке: их сдвигает рост высоты этого абзаца. */
  nextBlocksInColumn: string[];
  page: number;
  /** Текст рамки: спаны подряд. */
  text: string;
  /** Гарнитура для ядра: обобщённая (`serif-bold`) или установленная (`Times New Roman|bold`). */
  fontFamily: string;
  fontSize: number;
  color: string;
  /** На сколько первая базовая линия отстоит от верхнего края рамки. */
  firstBaseline: number;
  /** Куда идёт строка на экране, градусы против часовой: 0 — как обычно. */
  angle: number;
  rtl: boolean;
  /** Сколько физических строк в рамке. */
  lines: number;
  /**
   * Ширина каждой строки текста рамки, пункты, в порядке текста.
   *
   * Документ набирал строки сам и ужимал их под свою колонку: по метрикам
   * браузера такая строка выходит шире на пару процентов. Набор берёт ширину
   * из документа — и строка остаётся строкой, а не переносится заново.
   */
  lineWidths: number[];
  /** Номера показов (`TextRun.index`), из которых рамка собрана. */
  shows: number[];
  /** Шрифты всех показов прочитаны — рамку можно переписать. */
  editable: boolean;
  /** Ячейка таблицы или плашка, внутри которой лежит рамка: за её границы текст не выходит. */
  clip: ViewRect | null;
}

/** Модель разметки абзацев: лежит ли файл там, где его ждут. */
export interface LayoutModelStatus {
  /** Файл модели на месте. */
  available: boolean;
  /** Где его ждут. */
  path: string;
}

/** Рамки страницы. */
export interface PageFrames {
  page: number;
  frames: TextFrameInfo[];
}

/** Правка рамки текста: новый текст с оформлением, новая рамка и выравнивание. */
export interface TextFrameEdit {
  page: number;
  /** `TextFrameInfo.id`; пусто — новая рамка поверх страницы («Добавить текст»). */
  frame?: string;
  /** Новый текст рамки с оформлением; пустой массив — блок удаляется. */
  spans: InlineSpan[];
  /** Новая рамка в координатах интерфейса. */
  bbox: ViewRect;
  alignment?: TextAlign;
  /** Кегль основного текста, пункты: им набираются прогоны без своего кегля. */
  fontSize?: number | null;
  /** Цвет `#rrggbb` для прогонов без своего цвета. */
  color?: string | null;
  /** Шаг строк в пунктах. По умолчанию — 1,2 кегля. */
  lineHeight?: number | null;
  /** На сколько первая базовая линия отстоит от верхнего края рамки. */
  firstBaseline?: number | null;
  /** Сдвигать ли блоки ниже на разницу высот. */
  shiftFollowing?: boolean;
}

/** Итог записи рамки. */
export interface TextFrameReport {
  outcome: OpOutcome;
  /** Сколько строк получилось. */
  lines: number;
  /** Сколько показов старого текста снято. */
  removed: number;
  /** Сколько показов блоков ниже сдвинуто. */
  shifted: number;
  /** На сколько сдвинуты блоки ниже, пункты: вниз — плюс. */
  shift: number;
  /** Текст не уместился в рамку по высоте. */
  overflow: boolean;
  /** Сколько фрагментов текста осталось в исходном шрифте страницы. */
  keptSpans: number;
  /** Сколько фрагментов текста набрано системным шрифтом. */
  replacedSpans: number;
  /** Символы, которых нет в исходном шрифте страницы. */
  missingGlyphs: string[];
  /** Шрифт блока прочесть нельзя — текст набран системным шрифтом. */
  fontUnreadable: boolean;
}

/** Что делать с текстом, не влезшим в рамку. */
export type TextOverflow = 'new-pages' | 'clip';

/** Блок текста с переносом по словам, как в Word. */
export interface TextFlow {
  page: number;
  rect: ViewRect;
  text: string;
  fontFamily?: string;
  fontSize?: number;
  lineSpacing?: number;
  align?: TextAlign;
  color?: string;
  /** По умолчанию `new-pages`: остаток продолжается в той же рамке на новых листах. */
  overflow?: TextOverflow;
  /**
   * Переносить строки по ширине рамки (по умолчанию). `false` — «пишущая
   * машинка»: строки только по Enter, рамка расширяется до самой длинной.
   */
  wrap?: boolean;
  /**
   * Подложка блока: цвет, которым заливается рамка под текстом.
   *
   * `null` или «transparent» — не заливать. Ядро понимает оба.
   */
  background?: string | null;
}

export interface FlowReport {
  outcome: OpOutcome;
  /** Страницы, на которые лёг текст, — с учётом вставленных. */
  pages: number[];
  addedPages: number;
  lines: number;
  /** Не влезший текст — только при `overflow: 'clip'`. */
  remainder: string | null;
}

// ---------------------------------------------------------------------------
// Перевод
// ---------------------------------------------------------------------------

export type TranslationProvider = 'local' | 'deep-l' | 'google' | 'yandex' | 'open-ai' | 'custom';

export interface TranslationConfig {
  provider?: TranslationProvider;
  /** Язык оригинала или `auto`. */
  source?: string;
  target?: string;
  /**
   * Прямая подстановка ключа — для пакетного вызова и автоматизации.
   *
   * Окно его не пишет: ключи облачных служб живут в реестре ядра под DPAPI,
   * а не в `localStorage`. Пусто — ядро возьмёт ключ оттуда само.
   */
  apiKey?: string | null;
  model?: string | null;
  endpoint?: string | null;
  /** Какая из подключённых служб работает, когда провайдер — `custom`. */
  endpointId?: string | null;
}

export interface TranslationResult {
  text: string;
  provider: string;
  source: string;
  target: string;
  characters: number;
  elapsedMs: number;
}

export interface TranslationModelStatus {
  source: string;
  target: string;
  title: string;
  repo: string;
  installed: boolean;
  sizeBytes: number;
  downloadMb: number;
  path: string;
}

export interface CloudProviderInfo {
  id: Exclude<TranslationProvider, 'local' | 'custom'>;
  name: string;
  keyUrl: string;
  note: string;
  /** Ключ задан. Сам ключ из ядра не уходит никогда. */
  hasKey: boolean;
}

export interface TranslatorStatus {
  models: TranslationModelStatus[];
  modelsDir: string;
  cloudProviders: CloudProviderInfo[];
}

/**
 * Пределы вписывания перевода в рамку оригинала.
 *
 * Все поля необязательны: ядро добирает умолчания. Окно показывает человеку
 * только кегль и выход в поля — трекинг и масштаб слишком технические, чтобы
 * выносить их в настройки.
 */
export interface FitLimits {
  /** До какой доли ширины строку может сузить трекинг. */
  minTracking?: number;
  /** Предел горизонтального сжатия: 0.85 — это `Tz 85`. */
  minHorizontal?: number;
  /** Предел уменьшения кегля: 0.88 — «не более чем на 12 %». */
  minFontScale?: number;
  /** Сколько строк сверх исходного числа разрешено уместить в ту же высоту. */
  extraLines?: number;
  minLeadingFactor?: number;
  /** Разрешено ли выходить в пустые поля страницы. */
  allowOverflow?: boolean;
  overflowGap?: number;
  pageMargin?: number;
  maxOverflowRatio?: number;
}

/** До какой уступки дошло вписывание абзаца. */
export type FitStage =
  | 'natural'
  | 'leading'
  | 'tracking'
  | 'horizontal'
  | 'font-size'
  | 'overflow'
  | 'failed';

export interface DocumentTranslationOptions {
  config?: TranslationConfig;
  pages?: string | null;
  fit?: FitLimits;
  minCharacters?: number;
}

export interface TranslatedBlockReport {
  page: number;
  original: string;
  translated: string;
  skipped: boolean;
  reason: string | null;
  /** Не уложился даже со сжатием и выходом в поля. */
  overflow: boolean;
  /** До какой уступки дошли; у пропущенных абзацев пусто. */
  stage: FitStage | null;
  fontScale: number;
  horizontal: number;
  /** На сколько пунктов абзац вышел в поля. */
  expandedBy: number;
}

export interface DocumentTranslationReport {
  outcome: OpOutcome;
  blocks: TranslatedBlockReport[];
  translatedBlocks: number;
  skippedBlocks: number;
  overflowBlocks: number;
  /** Уложились, но шире оригинала: вышли в пустые поля. */
  expandedBlocks: number;
  source: string;
  target: string;
  /** Кто переводил: движок и модель. Пусто — переводила облачная служба. */
  engine: string;
  elapsedMs: number;
}

export interface ModelDownloadProgress {
  source: string;
  target: string;
  doneBytes: number;
  totalBytes: number;
}

/** Ход преобразования при открытии (DjVu): событие `convert://progress`. */
export interface ConvertProgress {
  /** Путь файла, как его передали в `openAsPdf`. */
  source: string;
  done: number;
  total: number;
}

// ---------------------------------------------------------------------------
// Книги: внешние ресурсы
// ---------------------------------------------------------------------------

/**
 * Внешний ресурс книги: картинка, адресованная по сети.
 *
 * Сама по себе книга сеть не трогает: список собирается при разборе, а
 * скачивает его человек — и только те адреса, которые прошли проверку.
 */
export interface BookExternalResource {
  /** Адрес целиком. */
  url: string;
  /** Домен: его показываем человеку. */
  domain: string;
  /** Есть ли он уже в кэше. */
  cached: boolean;
}

/** Что удалось скачать из внешних ресурсов, а что — нет. */
export interface BookExternalFetched {
  /** Сколько файлов скачалось. */
  done: number;
  /** Что не вышло: адрес и причина. */
  failed: { url: string; reason: string }[];
}

/**
 * Кэш собранных книг.
 *
 * Собранный PDF лежит на диске под отпечатком файла: книга при повторном
 * открытии не собирается заново.
 */
export interface BookCacheInfo {
  /** Сколько готовых книг лежит в кэше. */
  files: number;
  /** Сколько места они занимают, байт. */
  bytes: number;
  /** Где лежит кэш. */
  dir: string;
}

/** Результат превращения файла в PDF. */
export interface OpenedPdf {
  /** Путь к готовому PDF. */
  path: string;
  /** На что исходный файл ссылался вовне: у книги — картинки по сети. */
  external: BookExternalResource[];
  /** Замечания к разбору: что пришлось починить или потерять. */
  notes: string[];
}

/** Ход распознавания: событие `ocr://progress`. */
export interface OcrJobProgress {
  jobId: string;
  /** Сколько страниц из выбранных уже позади. */
  done: number;
  total: number;
  /** Страница, которую распознают сейчас; пусто — идёт запись файла. */
  page: number | null;
}

// ---------------------------------------------------------------------------
// Ход работы операций
// ---------------------------------------------------------------------------

/**
 * Ход работы операции над страницами: событие `op://progress`.
 *
 * Событие одно на все инструменты: различать их приходится по имени
 * операции. Каждая операция в ядре сообщает факты — «сделано столько-то из
 * стольких», — а как это называется в ленте, решает слой команд.
 */
export interface OpProgress {
  /** Какая операция идёт: «compress», «watermark»… */
  op: string;
  /** Фаза: «страницы», «обработка», «запись». */
  phase: string;
  /** Сколько единиц работы готово. */
  done: number;
  /** Сколько единиц работы всего. */
  total: number;
  /** Чем меряется ход: «страниц», «изображений». */
  unit: string;
  /** Какая страница только что готова; пусто — считают не страницы. */
  page: number | null;
  /** Номер задания, которому принадлежит ход: панель отличает свой от чужого. */
  jobId: string | null;
}

// ---------------------------------------------------------------------------
// Рецензирование
// ---------------------------------------------------------------------------

/** Что помечают: строки текста (`/Highlight`) или область листа (`/Square`). */
export type MarkKind = 'text' | 'area';

export interface ReviewMark {
  page: number;
  kind: MarkKind;
  /** Рамки в координатах интерфейса: у текста — по строке выделения. */
  rects: ViewRect[];
  text: string;
  author: string;
  color?: string | null;
}

export interface ReviewReply {
  page: number;
  /** `ReviewThread.id`. */
  thread: string;
  text: string;
  author: string;
}

export interface ReviewStateChange {
  page: number;
  thread: string;
  done: boolean;
  author: string;
}

export interface ReviewEdit {
  page: number;
  /** Ветка или ответ. */
  id: string;
  text: string;
}

export interface ReviewRemoval {
  page: number;
  id: string;
}

export interface ReviewComment {
  id: string;
  author: string | null;
  text: string;
  /** `ГГГГ-ММ-ДДТчч:мм:сс` по часам автора. */
  modified: string | null;
}

/** Пометка на странице, её комментарий, ответы и отметка «выполнено». */
export interface ReviewThread {
  id: string;
  page: number;
  /** `highlight`, `area` — свои; у чужих — подтип (`text`, `underline`, `ink`…). */
  kind: string;
  rects: ViewRect[];
  /** Текст под пометкой. */
  quote: string | null;
  author: string | null;
  text: string;
  modified: string | null;
  color: string | null;
  done: boolean;
  stateAuthor: string | null;
  replies: ReviewComment[];
}

export interface ReviewReport {
  outcome: OpOutcome;
  id: string;
}

/** Убрать разом выполненные правки или все. */
export interface ReviewClear {
  doneOnly: boolean;
}

export interface ReviewClearReport {
  outcome: OpOutcome;
  removed: number;
}

export interface TranslationProgress {
  jobId: string;
  /** `warming-up` — локальный сервер поднимает модель; бывает минутами. */
  phase: 'warming-up' | 'translating';
  done: number;
  total: number;
  /** Страница, на которой идёт перевод: 0 — страница неизвестна. */
  page: number;
  /** Кто переводит: движок и модель. */
  engine?: string | null;
}

/**
 * Кто переводит локально: движок и модель.
 *
 * Список зависит от скачанных моделей, поэтому он запрашивается, а не лежит
 * в настройках.
 */
export interface LocalEngine {
  /** `auto` — движок выбирает сам; иначе запись каталога. */
  id: string;
  title: string;
  /** Движок: кто выполняет перевод. */
  engine: string;
  /** Название модели. У автовыбора — та, что сработает. */
  model: string;
  /** Направление: `en→ru`. */
  direction: string;
  /** Модель скачана и готова к работе. */
  ready: boolean;
  /** Что сказать человеку, если модель не готова. */
  hint: string;
  /** Сколько модель занимает на диске. У автовыбора — ноль. */
  sizeBytes: number;
}

// ---------------------------------------------------------------------------
// Пакетная обработка
// ---------------------------------------------------------------------------

export type BatchStep =
  | { op: 'compress'; options?: CompressOptions }
  | { op: 'repair' }
  | { op: 'shred-metadata'; options?: ShredderOptions }
  | { op: 'redact'; options?: RedactOptions }
  | { op: 'protect'; options: ProtectOptions }
  | { op: 'unlock' }
  | { op: 'watermark'; options: WatermarkOptions }
  | { op: 'page-numbers'; options?: PageNumberOptions }
  | { op: 'rotate'; pages?: string; angle: number; mode?: RotateMode }
  | { op: 'crop'; options: CropOptions }
  | { op: 'extract-pages'; pages: string }
  | { op: 'delete-pages'; pages: string }
  | { op: 'to-pdfa' }
  | { op: 'to-images'; options?: ToImagesOptions }
  | { op: 'to-docx'; options?: ToDocxOptions }
  | { op: 'to-xlsx'; options?: ToXlsxOptions }
  | { op: 'to-text'; options?: ToTextOptions };

/** Что делать, когда документ не обработался. */
export type OnError = 'ask' | 'skip' | 'stop';

export interface BatchJob {
  inputs: string[];
  recursive?: boolean;
  outputDir?: string | null;
  suffix?: string;
  password?: string | null;
  steps: BatchStep[];
  /** 0 — по числу ядер минус одно. */
  parallelism?: number;
  /** По умолчанию `ask`: задание ждёт решения по проблемному документу. */
  onError?: OnError;
}

/** Вопрос по ходу дела: задание встало на проблемном документе и ждёт решения. */
export interface BatchQuestion {
  jobId: string;
  fileIndex: number;
  totalFiles: number;
  fileName: string;
  input: string;
  stepLabel: string;
  error: string;
}

export type BatchAnswer =
  | { action: 'skip' }
  | { action: 'skip-all' }
  | { action: 'replace'; path: string }
  | { action: 'stop' };

export interface BatchProgress {
  jobId: string;
  fileIndex: number;
  totalFiles: number;
  fileName: string;
  stepIndex: number;
  totalSteps: number;
  stepLabel: string;
  fraction: number;
  completedFiles: number;
  failedFiles: number;
}

export interface BatchFileResult {
  input: string;
  outputs: string[];
  ok: boolean;
  /** Документ пропущен по решению человека, а не сломался сам. */
  skipped: boolean;
  /** Какой файл обработали вместо проблемного. */
  replacedWith: string | null;
  error: string | null;
  elapsedMs: number;
  sizeBefore: number;
  sizeAfter: number;
}

export interface BatchReport {
  jobId: string;
  results: BatchFileResult[];
  succeeded: number;
  failed: number;
  /** Сколько документов пропущено по решению человека. */
  skipped: number;
  cancelled: boolean;
  elapsedMs: number;
  totalSizeBefore: number;
  totalSizeAfter: number;
}

// ---------------------------------------------------------------------------
// Прямая передача
// ---------------------------------------------------------------------------

export interface SendTicket {
  code: string;
  port: number;
  addresses: string[];
  totalSize: number;
  fileCount: number;
  expiresInSeconds: number;
}

export interface TransferProgress {
  code: string;
  fileName: string;
  fileIndex: number;
  totalFiles: number;
  bytesDone: number;
  bytesTotal: number;
  fraction: number;
  bytesPerSecond: number;
  stage: string;
}

export interface TransferResult {
  files: string[];
  bytes: number;
  elapsedMs: number;
  verified: boolean;
}

export interface TransferFinished {
  sessionId: string;
  ok: boolean;
  result?: TransferResult;
  error?: string;
}

// ---------------------------------------------------------------------------
// Оцифровка документов
// ---------------------------------------------------------------------------

/**
 * Протокол, которым приложение говорит с устройством.
 *
 * WIA — родная подсистема Windows, ей отдаётся предпочтение: служба работает в
 * отдельном процессе, и падение драйвера не уносит приложение. TWAIN — мир
 * производственных протяжных сканеров, где живут аппаратное выравнивание,
 * пропуск пустых листов и разделение пачки по штрихкоду.
 */
export type ScannerBackend = 'wia' | 'twain';

export interface ScannerDevice {
  /** Идентификатор с меткой протокола: `wia:…` или `twain:…`. */
  id: string;
  name: string;
  description: string;
  vendor: string;
  backend: ScannerBackend;
}

/** Что ответила каждая ветвь по отдельности — для разбора неполадок. */
export interface ScannerBackendNote {
  backend: ScannerBackend;
  available: boolean;
  devices: number;
  note: string | null;
}

export interface ScannerSupport {
  available: boolean;
  devices: ScannerDevice[];
  note: string | null;
  backendNotes: ScannerBackendNote[];
}

export type ScanColourMode = 'colour' | 'grayscale' | 'black-and-white';
export type ScanPaperSource = 'flatbed' | 'feeder' | 'duplex';

export interface ScanResolutionRange {
  min: number;
  max: number;
  step: number;
}

/** Что умеет конкретный аппарат — спрошено у него самого. */
export interface ScannerCapabilities {
  deviceId: string;
  name: string;
  backend: ScannerBackend;
  resolutions: number[];
  resolutionRange: ScanResolutionRange | null;
  colourModes: ScanColourMode[];
  hasFlatbed: boolean;
  hasFeeder: boolean;
  hasDuplex: boolean;
  bedSizeMm: [number, number] | null;
  hasNativeUi: boolean;
  notes: string[];
}

export interface ScanRequest {
  deviceId?: string | null;
  dpi?: number;
  colour?: ScanColourMode;
  source?: ScanPaperSource;
  /** Сколько листов брать из податчика. 0 — пока не кончатся. */
  pages?: number;
  folder?: string | null;
  /** Шаблон имени: `{дата}`, `{время}`, `{n}`. */
  nameTemplate?: string;
  /** Показать окно настроек самого драйвера вместо наших параметров. */
  nativeUi?: boolean;
}

export interface ScanProgress {
  page: number;
  pagesDone: number;
  percent: number;
  message: string;
}

export interface ScanReport {
  files: string[];
  /** Разрешение, которое в итоге приняло устройство. */
  dpi: number;
  notes: string[];
  cancelled: boolean;
}

export interface ScanResult {
  files: string[];
  folder: string;
}

/** На сколько четвертей оборота повёрнут лист. */
export interface ScanOrientation {
  quarters: number;
  /** Ответ подтверждён распознаванием, а не только формой профиля. */
  confident: boolean;
  note: string | null;
}

/** Точка в координатах исходного снимка: начало — левый верхний угол. */
export interface ScanPoint {
  x: number;
  y: number;
}

/** Четыре угла листа. Порядок обхода фиксирован. */
export interface Quad {
  topLeft: ScanPoint;
  topRight: ScanPoint;
  bottomRight: ScanPoint;
  bottomLeft: ScanPoint;
}

/** Кто поставил рамку. */
export type BoundarySource = 'algorithmic' | 'neural' | 'content-fallback' | 'full-frame';

/** Чем искать границы листа. */
export type DetectMode = 'auto' | 'basic-only' | 'ai-only';

export interface BoundaryResult {
  quad: Quad;
  /** Границы найдены автоматически, а не подставлены рамкой кадра. */
  detected: boolean;
  areaRatio: number;
  /** Уверенность в рамке, 0…1. У математики — оценка кандидата, у сети — своя. */
  score: number;
  source: BoundarySource;
  note: string | null;
}

export interface QualityReport {
  sharpness: number;
  brightness: number;
  isBlurry: boolean;
  isTooDark: boolean;
  /** Разброс яркости по странице: насколько она вообще не пустая. */
  contrast: number;
  /** Доля выбитых в белое мест: блик от вспышки или лампы. */
  glare: number;
  /** Строк текста, найденных на странице. */
  textLines: number;
  /** Есть ли на странице что читать. */
  hasText: boolean;
  /** Блики есть — часть текста могла выгореть. */
  isGlare: boolean;
  warnings: string[];
}

export interface PageAnalysis {
  source: string;
  width: number;
  height: number;
  boundary: BoundaryResult;
  quality: QualityReport;
  previewDataUrl: string;
}

export type ScanFilter = 'auto' | 'original' | 'magic-color' | 'black-and-white' | 'grayscale';

export interface ScanPage {
  id: string;
  source: string;
  quad?: Quad | null;
  filter?: ScanFilter;
  /** Поворот на четверти оборота: 0, 1, 2, 3. */
  rotation?: number;
  deskew?: boolean;
}

export interface ScanProcessOptions {
  filter?: ScanFilter;
  paletteSize?: number;
  valueThreshold?: number;
  saturationThreshold?: number;
  saturate?: boolean;
  binarizationStrength?: number;
  maxSkew?: number;
  /** Выравнивать освещение: убрать тень от руки и перепад света. */
  illumination?: boolean;
  /** Выпрямлять изогнутый лист. */
  dewarp?: boolean;
}

/**
 * Формат листа готового документа.
 *
 * `auto` — размер берётся из снимка и разрешения: лист, отсканированный в
 * 300 dpi, и так выходит в натуральную величину. Остальное — приведение к
 * стандарту, с полями и сохранением пропорций.
 */
export type ScanPaper = 'auto' | 'a3' | 'a4' | 'a5' | 'letter' | 'legal';

export interface ScanExportOptions {
  /**
   * Пороги обработки — вложенным объектом, как в ядре (`ExportOptions::process`).
   * Плоские поля serde молча выбросил бы. Фильтр берётся у листа, а не отсюда.
   */
  process?: ScanProcessOptions;
  dpi?: number;
  jpegQuality?: number;
  paper?: ScanPaper;
}

/** Кусок снимка с фильтром — для шторки «до / после» в редакторе границ. */
export interface FilteredFrame {
  dataUrl: string;
  /** Где кусок лежит на снимке — в пикселях оригинала. */
  left: number;
  top: number;
  width: number;
  height: number;
}

export interface PagePreview {
  id: string;
  dataUrl: string;
  width: number;
  height: number;
  elapsedMs: number;
}

// ---------------------------------------------------------------------------
// Менеджер моделей
// ---------------------------------------------------------------------------

/** К чему относится модель. */
export type AiCapability =
  | 'translate'
  | 'ocr'
  | 'page-detection'
  | 'layout'
  | 'dewarp'
  | 'orientation';

/** Чем модель исполняется. */
export type AiRuntime = 'onnx' | 'windows-builtin' | 'open-ai-compatible' | 'cloud' | 'firefox';

/** Откуда модель взялась. */
export type AiOrigin = 'catalog' | 'system' | 'user-file' | 'user-endpoint' | 'discovered';

/**
 * Как приложение пользуется нейросетями — мастер-выключатель.
 *
 * «Никогда» запрещает локальные модели целиком: и поиск границ нейросетью,
 * и PP-OCR, и разметку страницы, и переводчики на весах. Службы — и
 * облачные, и локальные серверы — под запрет не попадают: это отдельные
 * программы, которые человек настроил сам.
 */
export type AiUsage = 'auto' | 'never';

/**
 * Чем считать модели ONNX.
 *
 * «Авто» — крупные модели перевода на видеокарте, мелкие на процессоре:
 * пересылка весов туда и обратно съедает выигрыш на мелких моделях.
 */
export type AiExecutionProvider = 'auto' | 'cpu' | 'direct-ml';

/** Настройки ИИ: мастер-выключатель и место счёта. */
export interface AiSettings {
  usage: AiUsage;
  executionProvider: AiExecutionProvider;
}

/**
 * Приговор о совместимости. Считает ядро, а не окно: правило «сколько памяти
 * нужно» в двух местах разъехалось бы на первой же правке.
 */
export type AiFitness = 'recommended' | 'cpu-only' | 'not-recommended' | 'unavailable';

/**
 * На каком языке говорит служба.
 *
 * Облачные переводчики — тоже диалекты: любая служба подключается одним
 * окном и живёт одной записью в реестре ядра.
 */
export type AiEndpointDialect =
  | 'open-ai-chat'
  | 'libre-translate'
  | 'deep-l'
  | 'google'
  | 'yandex'
  | 'google-web'
  | 'bing-web'
  | 'yandex-web'
  | 'my-memory'
  | 'http';

/**
 * Запрос к произвольной службе. В строках — подстановки `{{text}}`,
 * `{{source}}`, `{{target}}`, `{{key}}`.
 */
export interface AiHttpTemplate {
  method: 'GET' | 'POST' | 'PUT';
  /** Строки «Имя: значение». */
  headers: string;
  body: string;
  /** Путь к переводу в ответе: `translations.0.text` или `/translations/0/text`. */
  response: string;
}

export interface AiFitnessVerdict {
  fitness: AiFitness;
  needsRam: number;
  needsVram: number;
  reason: string;
}

export interface AiGpuInfo {
  name: string;
  dedicatedVram: number;
  availableVram: number;
  integrated: boolean;
  vendor: 'nvidia' | 'amd' | 'intel' | 'other';
}

export interface AiMachineProfile {
  cpuBrand: string;
  physicalCores: number;
  logicalCores: number;
  avx2: boolean;
  totalRam: number;
  /** Свободно прямо сейчас — по ней и считается приговор. */
  availableRam: number;
  gpus: AiGpuInfo[];
  modelsFreeSpace: number;
  power: AiPowerStatus;
}

export interface AiPowerStatus {
  /** Работает от батареи прямо сейчас. */
  onBattery: boolean;
  batteryPercent: number | null;
}

export type AiInstallState =
  | { kind: 'absent' }
  | { kind: 'broken'; reason: string }
  | { kind: 'ready'; path: string }
  | { kind: 'reachable' }
  | { kind: 'unreachable'; reason: string };

/** Что известно про обновления своей модели. */
export interface AiUpdateInfo {
  /** Откуда берутся новые веса. */
  source: string;
  /** На сервере лежит другое. */
  available: boolean;
  /** Чем кончилась последняя проверка. */
  note: string | null;
  /** Когда проверяли, секунды эпохи. Пусто — ни разу. */
  checkedAt: number | null;
}

export interface AiModelCard {
  id: string;
  title: string;
  note: string;
  capability: AiCapability;
  runtime: AiRuntime;
  origin: AiOrigin;
  state: AiInstallState;
  sizeBytes: number;
  languages: string[];
  verdict: AiFitnessVerdict;
  /** Есть ли сохранённый ключ. Сам ключ из ядра не уходит никогда. */
  hasKey: boolean;
  removable: boolean;
  /** Лучший выбор в своей категории. */
  isRecommended: boolean;
  /** Почему скачать нельзя — обычно не хватает места на диске. */
  installBlocked: string | null;
  /** Обновления: пусто, если источник не задан. */
  update: AiUpdateInfo | null;
}

export interface AiManagerView {
  machine: AiMachineProfile;
  models: AiModelCard[];
  modelsDir: string;
  modelsDirIsDefault: boolean;
}

export interface AiRelocation {
  moved: number;
  /** Что осталось в прежней папке и почему — поимённо. */
  leftBehind: string[];
}

export interface AiStorageChange {
  relocation: AiRelocation;
  view: AiManagerView;
}

export interface AiDiscoveredServer {
  title: string;
  baseUrl: string;
  models: string[];
}

export interface AiEndpointCheck {
  ok: boolean;
  message: string;
}

export interface AiDownloadProgress {
  id: string;
  doneBytes: number;
  totalBytes: number;
}

/**
 * Что уходит в ядро при сохранении своей службы.
 *
 * `apiKey` пустой означает «не менять», а не «стереть»: окно ключа не знает —
 * обратно он не отдаётся, — и присылает пустое поле при любой правке названия.
 */
export interface AiEndpointInput {
  id?: string | null;
  title: string;
  capability: AiCapability;
  baseUrl: string;
  model: string;
  dialect: AiEndpointDialect;
  enabled?: boolean;
  apiKey?: string | null;
  /** Каталог Yandex Cloud — нужен токенам, но не ключу API. */
  folderId?: string | null;
  template?: AiHttpTemplate | null;
}

/** Служба для правки в окне подключения: всё, кроме ключа. */
export interface AiEndpointPublic {
  id: string;
  title: string;
  capability: AiCapability;
  baseUrl: string;
  model: string;
  dialect: AiEndpointDialect;
  enabled: boolean;
  hasKey: boolean;
  folderId: string | null;
  template: AiHttpTemplate | null;
}

// ---------------------------------------------------------------------------
// Проводник
// ---------------------------------------------------------------------------

/** Стадия работы задания из проводника. */
export type ShellState = 'working' | 'done' | 'failed';

/**
 * Ход работы задания из проводника: конвертации или объединения.
 *
 * Полезная нагрузка события `app://shell-progress`. Гранулярность — по
 * файлам: движок конвертации о ходе не рассказывает, поэтому процентов
 * здесь нет — есть текущий файл и счётчик сделанного.
 */
export interface ShellProgress {
  state: ShellState;
  /** Заголовок операции: «Конвертировать в PDF» или «Объединить в PDF». */
  title: string;
  /** Текущий файл — имя без пути. */
  file: string | null;
  /** Сколько файлов сделано. */
  done: number;
  /** Сколько всего. */
  total: number;
  /** Итог: имя готового файла или текст ошибки. */
  message: string | null;
}
