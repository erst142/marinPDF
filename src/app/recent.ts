/**
 * Недавние файлы — то, что человек открывал в последний раз.
 *
 * Список нужен на пустом экране: заходить в «Выбрать файлы» и искать папку
 * каждый раз, когда нужен один и тот же документ, — лишний круг. Хранится
 * он рядом с настройками, но отдельно: это не предпочтение, а след работы.
 *
 * Записи десять: больше десяти — уже не «недавние», а «все», и список
 * перестаёт помогать.
 */

const KEY = 'marinpdf.recent.v1';
const LIMIT = 10;

export interface RecentFile {
  path: string;
  name: string;
  pageCount: number;
  /** Когда открывали — в миллисекундах от начала отсчёта. */
  lastOpenedAt: number;
}

/** Список недавних файлов — самый новый первым. */
export function readRecentFiles(): RecentFile[] {
  try {
    const raw = window.localStorage.getItem(KEY);
    const parsed = raw ? (JSON.parse(raw) as unknown) : [];
    if (!Array.isArray(parsed)) return [];
    return parsed.filter((item): item is RecentFile => {
      if (!item || typeof item !== 'object') return false;
      const entry = item as Partial<RecentFile>;
      return typeof entry.path === 'string' && typeof entry.name === 'string';
    });
  } catch {
    return [];
  }
}

function writeRecentFiles(files: RecentFile[]): void {
  try {
    window.localStorage.setItem(KEY, JSON.stringify(files.slice(0, LIMIT)));
  } catch {
    // Хранилище недоступно — список просто не сохранится.
  }
}

/** Запомнить открытый файл: он встаёт первым, прежние уходят вниз. */
export function rememberRecentFile(path: string, name: string, pageCount: number): void {
  if (!path) return;
  const rest = readRecentFiles().filter((file) => file.path !== path);
  writeRecentFiles([
    { path, name, pageCount, lastOpenedAt: Date.now() },
    ...rest,
  ]);
}

/** Забыть файл: он больше не лежит на диске, и открывать его нечем. */
export function forgetRecentFile(path: string): void {
  writeRecentFiles(readRecentFiles().filter((file) => file.path !== path));
}
