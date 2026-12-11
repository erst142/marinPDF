/**
 * Рукописная подпись: последние подписи и запись PNG на диск.
 *
 * Подписи лежат в хранилище браузера: человек подписывает документы часто,
 * и искать каждую заново — лишний круг. Хранятся три последние: больше
 * не нужно, а места они занимают немало.
 *
 * Файл для вставки пишет плагин файлов ядра приложения: подпись должна
 * лежать на диске, потому что вставка картинки в документ идёт путём
 * `editor_insert_image`, а тот берёт файл.
 */

const KEY = 'marinpdf.signatures.v1';
const LIMIT = 3;

/** Последние подписи — новые сверху. */
export function readRecentSignatures(): string[] {
  try {
    const raw = window.localStorage.getItem(KEY);
    const parsed = raw ? (JSON.parse(raw) as unknown) : [];
    if (!Array.isArray(parsed)) return [];
    return parsed.filter((item): item is string => typeof item === 'string');
  } catch {
    return [];
  }
}

/** Запомнить подпись: она встаёт первой, лишние уходят. */
export function rememberSignature(dataUrl: string): void {
  try {
    const rest = readRecentSignatures().filter((item) => item !== dataUrl);
    window.localStorage.setItem(KEY, JSON.stringify([dataUrl, ...rest].slice(0, LIMIT)));
  } catch {
    // Хранилище переполнено или недоступно — подпись просто не запомнится.
  }
}

/** Байты из картинки в формате PNG. */
export function pngBytes(dataUrl: string): Uint8Array {
  const base64 = dataUrl.slice(dataUrl.indexOf(',') + 1);
  const binary = atob(base64);
  const bytes = new Uint8Array(binary.length);
  for (let index = 0; index < binary.length; index += 1) {
    bytes[index] = binary.charCodeAt(index);
  }
  return bytes;
}

/**
 * Записать файл на диск.
 *
 * Пишет плагин файлов: приложение уже дало на это право, а своего способа
 * писать байты из интерфейса у него нет. Путь берётся у ядра — тот же
 * временный каталог, где лежат черновики правок.
 */
export async function writeBinaryFile(path: string, bytes: Uint8Array): Promise<void> {
  const { invoke } = await import('@tauri-apps/api/core');
  // Путь идёт заголовком запроса, а заголовки HTTP умеют только ISO-8859-1:
  // кириллический путь ронял `Headers` («String contains non ISO-8859-1 code
  // point»). Плагин ждёт путь закодированным — так же его шлёт собственный
  // модуль, и так же его потом разбирает ядро.
  await invoke('plugin:fs|write_file', bytes, { headers: { path: encodeURIComponent(path) } });
}
