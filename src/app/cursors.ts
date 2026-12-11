/**
 * Курсоры режимов указателя.
 *
 * У каждого режима свой курсор: у карандаша — карандаш, у ластика — ластик,
 * у тех, кто тянет рамку, — рамка, у ссылки — цепочка. Один перекрест на все
 * режимы говорил только «здесь что-то произойдёт», а что именно — человек
 * узнавал уже по результату.
 *
 * Картинки — SVG в `data:`-адресе, а не файлы: курсор рисует браузер, и адрес
 * файла пришлось бы собирать с учётом `base` сборки, а `data:` работает
 * одинаково и в окне, и в отладочной сборке. У всех значков один приём: белая
 * кайма под чёрным контуром, а внутри — заливка своим цветом. Контур держит
 * значок на белом листе, кайма — на тёмной подложке. Размер 28×28: Windows умеет
 * курсоры до 32×32, а мельче значок теряется на странице.
 */

import type { PointerTool } from './view';

/** Сторона значка в точках. */
const SIZE = 28;

/** Адреса картинок: один значок — один адрес, а не новый на каждую перерисовку. */
const pictures = new Map<string, string>();

/** Адрес картинки значка. */
function picture(body: string): string {
  let url = pictures.get(body);
  if (!url) {
    const svg =
      `<svg xmlns="http://www.w3.org/2000/svg" width="${SIZE}" height="${SIZE}" viewBox="0 0 ${SIZE} ${SIZE}">` +
      `${body}</svg>`;
    url = `data:image/svg+xml,${encodeURIComponent(svg)}`;
    pictures.set(body, url);
  }
  return url;
}

/** Картинка курсора с точкой, за которую он держится, и запасным курсором. */
function cursor(body: string, x: number, y: number, fallback: string): string {
  return `url("${picture(body)}") ${x} ${y}, ${fallback}`;
}

// Углы рамки и перекрест — общие для всех режимов, которые тянут рамку.
const BRACKETS = 'M2 9V2H9M19 2H26V9M26 19V26H19M9 26H2V19';
const CROSS = 'M14 9V19M9 14H19';

/**
 * Силуэт: чёрная заливка с белым ободком.
 *
 * Ободок нужен ради тёмной подложки: там чёрный силуэт без него не виден.
 * Внутри силуэта ничего нет: на двадцати восьми точках детали не читаются,
 * а только мешают — значок должен узнаваться с одного взгляда.
 */
function solid(body: string): string {
  return (
    `<g fill="#fff" stroke="#fff" stroke-width="3.2" stroke-linejoin="round" stroke-linecap="round">${body}</g>` +
    `<g fill="#000" stroke="none">${body}</g>`
  );
}

/**
 * Линии: тонкая чёрная линия с белым ободком.
 *
 * Ободок гасит линию на тёмном фоне, а сама линия остаётся тонкой: рамка
 * должна намечать место, а не закрашивать его.
 */
function lines(body: string): string {
  return (
    `<g fill="none" stroke="#fff" stroke-width="3.8" stroke-linecap="round" stroke-linejoin="round">${body}</g>` +
    `<g fill="none" stroke="#000" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round">${body}</g>`
  );
}

/** Рамка с перекрестом: снимок, прямоугольник, круг, примечание. */
const FRAME = lines(`<path d="${BRACKETS}${CROSS}"/>`);

/** Рамка с чёрной плашкой: «Замазать». */
const REDACT = lines(`<path d="${BRACKETS}"/>`) + solid('<rect x="9" y="9" width="10" height="10"/>');

/** Рамка с квадратиками кода: поиск QR-кодов. */
const QR =
  lines(`<path d="${BRACKETS}"/>`) +
  solid(
    '<rect x="9.5" y="9.5" width="4" height="4"/>' +
    '<rect x="14.5" y="9.5" width="4" height="4"/>' +
    '<rect x="9.5" y="14.5" width="4" height="4"/>' +
    '<rect x="14.5" y="14.5" width="4" height="4"/>'
  );

/**
 * Карандаш: остриё — в левом нижнем углу, за него курсор и держится.
 *
 * Силуэт без деталей: корпус и заострённый конец. Белая черта у основания
 * острия отделяет его от корпуса — без неё карандаш не отличить от маркера.
 */
const PENCIL = `
  <g transform="rotate(45 14 14)">
    ${solid('<path d="M10.5 3H17.5V18.5L14 25.5L10.5 18.5Z"/>')}
    <path d="M10.8 18.5H17.2" stroke="#fff" stroke-width="1.1" stroke-linecap="round"/>
  </g>`;

/**
 * Ластик: рабочая сторона — в левом нижнем углу.
 *
 * Прямоугольник с одной чертой по диагонали: этой чертой ластик и узнают.
 */
const ERASER = `
  <g transform="rotate(45 14 14)">
    ${solid('<rect x="8.5" y="4" width="11" height="20" rx="2"/>')}
    <path d="M9 24L19 4" stroke="#fff" stroke-width="1.2" stroke-linecap="round"/>
  </g>`;

/**
 * Маркер: корпус широкий, наконечник срезан — как у фломастера.
 *
 * Чёрным — потому что белый сливается с бумагой: на белом листе белый значок
 * не видно, и курсор кажется пустым местом.
 */
const MARKER = `
  <g transform="rotate(45 14 14)">
    ${solid('<path d="M8.5 2.5H19.5V16.5L18 22.5L11.5 25.5L8.5 16.5Z"/>')}
    <path d="M8.5 6.5H19.5" stroke="#fff" stroke-width="1.2" stroke-linecap="round"/>
  </g>`;

/**
 * Цепочка: «Ссылка».
 *
 * Ободок второго кольца перекрывает первое — так кольца и выглядят
 * сцепленными, а не просто рядом.
 */
const LINK = `
  <g transform="rotate(-45 14 14)" fill="none" stroke-linecap="round">
    <rect x="3.5" y="10" width="12" height="8" rx="4" stroke="#fff" stroke-width="3.6"/>
    <rect x="3.5" y="10" width="12" height="8" rx="4" stroke="#000" stroke-width="1.8"/>
    <rect x="12.5" y="10" width="12" height="8" rx="4" stroke="#fff" stroke-width="3.6"/>
    <rect x="12.5" y="10" width="12" height="8" rx="4" stroke="#000" stroke-width="1.8"/>
  </g>`;

/**
 * Курсор режима указателя.
 *
 * `byText` — режим, который работает по выделенному тексту (ссылка
 * «выделение»): там не тянут рамку, а выделяют текст, и курсор у него такой
 * же, как у выделения.
 */
export function pointerCursor(tool: PointerTool, byText = false): string {
  switch (tool) {
    case 'hand':
      return 'grab';
    case 'select':
      return 'text';
    case 'pen':
      return cursor(PENCIL, 6, 22, 'crosshair');
    case 'eraser':
      return cursor(ERASER, 7, 21, 'cell');
    case 'link':
      return byText ? 'text' : cursor(LINK, 14, 14, 'crosshair');
    case 'redact':
      return cursor(REDACT, 14, 14, 'crosshair');
    case 'rect':
    case 'ellipse':
    case 'note':
      return cursor(FRAME, 14, 14, 'crosshair');
    case 'qr':
      return cursor(QR, 14, 14, 'crosshair');
    case 'highlight':
      // Маркер показывается маркером в обоих видах: «только текст» отличается
      // тем, что подсветка ложится по выделению, а не тем, что рисует мышь.
      return cursor(MARKER, 5, 21, 'crosshair');
    case 'snapshot':
      return cursor(FRAME, 14, 14, 'crosshair');
    // Редактор: рамку тянут для блока, картинки и пометки области. В правке
    // готового текста мышь щёлкает по строкам, и там рамки на курсоре не надо.
    case 'edit':
      return 'crosshair';
  }
}

/**
 * Прогрев значков.
 *
 * Браузер рисует курсор, когда картинка уже загружена; до этого он показывает
 * запасной. Значки поэтому читаются заранее: включённый инструмент не должен
 * «мигать» стрелкой, и человек не должен гадать, что он взял.
 */
export function preloadCursors(): void {
  if (typeof Image === 'undefined') return;
  for (const body of [PENCIL, ERASER, MARKER, LINK, REDACT, FRAME, QR]) {
    const image = new Image();
    image.src = picture(body);
    void image.decode().catch(() => undefined);
  }
}
