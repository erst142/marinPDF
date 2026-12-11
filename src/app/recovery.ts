/**
 * Пути открытых документов — на случай, если интерфейс упал.
 *
 * Хранилище в памяти живёт отдельно от стора: граница ошибок стоит **выше**
 * провайдера документа, и добраться до его состояния оттуда нельзя. Поэтому
 * пути копируются сюда по мере открытия, а граница ошибок читает их, когда
 * интерфейс упал.
 *
 * После перезагрузки документы открываются снова: пути лежат в хранилище
 * браузера, и старт приложения их подхватывает.
 */

const RECOVERY_KEY = 'marinpdf.recovery.v1';

let openPaths: string[] = [];

/** Запомнить пути, которые сейчас открыты. */
export function rememberOpenPaths(paths: string[]): void {
  openPaths = [...paths];
}

/** Пути, которые были открыты в момент сбоя. */
export function openPathsForRecovery(): string[] {
  return [...openPaths];
}

/** Положить пути в хранилище — их подхватит следующий запуск. */
export function storeRecoveryPaths(paths: string[]): void {
  try {
    window.localStorage.setItem(RECOVERY_KEY, JSON.stringify(paths));
  } catch {
    // Приватный режим или запрет на хранилище: после перезагрузки документы
    // просто откроются по списку недавних файлов.
  }
}

/** Забрать пути из хранителя и забыть их: второй раз открывать не нужно. */
export function takeRecoveryPaths(): string[] {
  try {
    const raw = window.localStorage.getItem(RECOVERY_KEY);
    window.localStorage.removeItem(RECOVERY_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw) as unknown;
    if (!Array.isArray(parsed)) return [];
    return parsed.filter((item): item is string => typeof item === 'string');
  } catch {
    return [];
  }
}
