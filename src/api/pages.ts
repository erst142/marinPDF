/**
 * Адреса картинок страниц — протокол `pdfpage://`.
 *
 * ## Почему картинки берутся по адресу, а не приходят строкой
 *
 * Раньше лист рисовало ядро, кодировало PNG в base64 и отдавало строкой через
 * IPC, а просмотрщик ставил её в `<img src="data:image/png;base64,…">` и
 * держал два десятка таких строк в кэше. Один лист A4 в 300 dpi — это
 * мегабайты PNG, на треть больше в base64 и **вдвое** от base64 в куче
 * браузера, потому что строка там лежит в UTF-16. Память горела на ровном
 * месте, а разбор мегабайтной строки на каждую страницу подтормаживал прокрутку.
 *
 * Теперь в куче JS остаётся строка адреса. Байты идут мимо: ядро отвечает
 * готовым PNG, а раскладывает его по памяти и выбрасывает из неё сам браузер —
 * ровно так, как он это делает с любой картинкой на любой странице.
 *
 * ## Пропуск
 *
 * В адресе стоит не путь к файлу, а разовый пропуск (`api.grantPageAccess`).
 * Пути и пароля в адресе нет, и это не единственная польза: пропуск меняется
 * при каждой выдаче, а правка «на месте» выдачу повторяет. Значит после
 * поворота, обрезки или цензуры адреса всех страниц становятся другими сами
 * собой, и показать картинку прежнего состояния браузеру просто неоткуда.
 *
 * ## Откуда берётся начало адреса
 *
 * Руками его писать нельзя. WebView2 не умеет нестандартные схемы, поэтому на
 * Windows `pdfpage://localhost/…` превращается в `http://pdfpage.localhost/…`,
 * а на остальных системах остаётся как есть. Разницу знает `convertFileSrc` —
 * у него и спрашиваем, передав пустой путь.
 */

import { convertFileSrc } from '@tauri-apps/api/core';
import { t } from '../lang/core';

import type { BoxRect, PageTextLayer } from './types';

/** Имя схемы. Обязано совпадать с `pageproto::SCHEME` и с политикой в `tauri.conf.json`. */
const SCHEME = 'pdfpage';

let cachedOrigin: string | null = null;

function origin(): string {
  if (cachedOrigin === null) {
    try {
      // Пустой путь даёт голое начало адреса: `http://pdfpage.localhost/`.
      cachedOrigin = convertFileSrc('', SCHEME);
    } catch {
      // Вне Tauri (сборка фронтенда в одиночку) картинок всё равно не будет —
      // важно лишь не уронить модуль при загрузке.
      cachedOrigin = `${SCHEME}://localhost/`;
    }
  }
  return cachedOrigin;
}

/**
 * Номер правки в адресе страницы.
 *
 * Ядро отвечает на картинки и слои с заголовком `no-store`: кэш держит оно
 * само, а не браузер. Поэтому, когда файл под пропуском меняется, адрес
 * страницы должен стать другим — иначе браузер не спросит заново, а ядро
 * отдаст ему картинку прежнего состояния.
 *
 * Номер растёт только у страниц, которых коснулась правка: адреса остальных
 * остаются прежними, и их картинки приходят из кэша ядра сразу.
 */
const generations = new Map<string, number>();
const revisions = new Map<string, Map<number, number>>();

function revisionOf(token: string, page: number): number {
  return (generations.get(token) ?? 0) + (revisions.get(token)?.get(page) ?? 0);
}

/**
 * Отмечает страницы, которые надо запросить заново.
 *
 * `null` — правка могла коснуться любой страницы: меняются все адреса.
 */
export function invalidatePages(token: string, pages: number[] | null): void {
  if (!pages || pages.length === 0) {
    generations.set(token, (generations.get(token) ?? 0) + 1);
    revisions.delete(token);
    return;
  }
  const map = revisions.get(token) ?? new Map<number, number>();
  for (const page of pages) map.set(page, (map.get(page) ?? 0) + 1);
  revisions.set(token, map);
}

/**
 * Лист документа в заданном разрешении.
 *
 * Разрешение — часть адреса намеренно: при изменении масштаба меняется адрес,
 * браузер сам сходит за новой картинкой, а до её прихода продолжает рисовать
 * прежнюю. Мигания нет, и хранить предыдущую картинку самим не нужно.
 */
export function pageUrl(token: string, page: number, dpi: number): string {
  return `${origin()}page/${token}/${page}?dpi=${Math.round(dpi)}&rev=${revisionOf(token, page)}`;
}

/**
 * Эскиз для панели слева.
 *
 * `maxDimension` — длинная сторона в точках **экрана**: панель считает её от
 * ширины эскиза на экране и `devicePixelRatio` (см. `LeftSidebar`).
 */
export function thumbnailUrl(token: string, page: number, maxDimension = 200): string {
  return `${origin()}thumb/${token}/${page}?max=${Math.round(maxDimension)}&rev=${revisionOf(token, page)}`;
}

/**
 * Снимок прямоугольной области страницы.
 *
 * Рамка — в пунктах от левого верхнего угла видимой страницы. Разрешение не
 * задаём: ядро возьмёт то, в котором растр лежит в самом документе, и скажет
 * об этом заголовком (см. [`fetchSnapshot`]).
 */
export function regionUrl(token: string, page: number, region: BoxRect, dpi?: number): string {
  const query = new URLSearchParams({
    x: String(region.x),
    y: String(region.y),
    w: String(region.width),
    h: String(region.height),
  });
  if (dpi !== undefined) query.set('dpi', String(Math.round(dpi)));
  query.set('rev', String(revisionOf(token, page)));
  return `${origin()}region/${token}/${page}?${query.toString()}`;
}

/**
 * Текстовый слой страницы: слова с координатами для выделения мышью.
 *
 * Слой берётся по протоколу, а не отдельной командой, и это не переименование:
 * раньше команда открывала документ заново на каждую страницу. На книге в
 * четыре тысячи страниц это стоило 15 мс у первой страницы и 149 мс у
 * последней (замер), а заодно занимало замок движка — картинки в это время
 * не рисовались вовсе. По протоколу документ уже открыт и держится потоком
 * отрисовки.
 */
export function textUrl(token: string, page: number): string {
  return `${origin()}text/${token}/${page}?rev=${revisionOf(token, page)}`;
}

/** Забирает текстовый слой страницы. */
export async function fetchTextLayer(token: string, page: number): Promise<PageTextLayer> {
  const response = await fetch(textUrl(token, page));
  if (!response.ok) {
    throw new Error((await response.text()) || t('app.coreError', { status: response.status }));
  }
  return (await response.json()) as PageTextLayer;
}

export interface Snapshot {
  blob: Blob;
  width: number;
  height: number;
  /** Разрешение, которое выбрало ядро. */
  dpi: number;
}

/**
 * Забирает снимок области двоичным блобом — таким его и ждёт буфер обмена.
 *
 * Здесь, в отличие от `<img>`, заголовки CORS важны по-настоящему: страница
 * приложения и протокол живут на разных источниках, и без
 * `Access-Control-Allow-Origin` ответ до кода не дошёл бы вовсе, а без
 * `Access-Control-Expose-Headers` до него не дошли бы размеры и разрешение.
 */
export async function fetchSnapshot(
  token: string,
  page: number,
  region: BoxRect,
  dpi?: number,
): Promise<Snapshot> {
  const response = await fetch(regionUrl(token, page, region, dpi));
  if (!response.ok) {
    throw new Error((await response.text()) || t('app.coreError', { status: response.status }));
  }
  return {
    blob: await response.blob(),
    width: Number(response.headers.get('X-Page-Width') ?? 0),
    height: Number(response.headers.get('X-Page-Height') ?? 0),
    dpi: Number(response.headers.get('X-Page-Dpi') ?? 0),
  };
}
