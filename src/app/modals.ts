/**
 * Стек открытых модальных окон.
 *
 * Нужен глобальному перехвату щипка и колеса (`app/view.tsx`): пока на экране
 * окно, масштаб документа за ним меняться не должен. Если у окна есть своя
 * настройка масштаба — жест уходит ему и только ему; если нет — жест гасится.
 *
 * Окна, которые о себе не сообщили, перехват узнаёт по `aria-modal` в разметке
 * и тоже гасит жест: масштаб документа за окном не трогается.
 */

/** Что окно делает с жестом масштаба. */
export type ModalZoom = (event: WheelEvent) => void;

export interface ModalEntry {
  /** Имя окна: по нему окно снимается со стека. */
  id: string;
  /** Своя настройка масштаба; `null` — окно на жест не отвечает. */
  zoom: ModalZoom | null;
}

const stack: ModalEntry[] = [];

/**
 * Записать окно на вершину стека. Возвращает функцию, которая его снимет.
 *
 * Повторная запись того же окна поднимает его наверх: жест достаётся тому
 * окну, которое открыли последним.
 */
export function pushModal(id: string, zoom: ModalZoom | null = null): () => void {
  const existing = stack.findIndex((entry) => entry.id === id);
  if (existing >= 0) stack.splice(existing, 1);
  stack.push({ id, zoom });
  return () => {
    const index = stack.findIndex((entry) => entry.id === id);
    if (index >= 0) stack.splice(index, 1);
  };
}

/** Верхнее окно стека; `null` — зарегистрированных окон нет. */
export function topModal(): ModalEntry | null {
  return stack.length > 0 ? stack[stack.length - 1] : null;
}

/** Открыто ли на экране хоть одно модальное окно — зарегистрированное или нет. */
export function modalOpen(): boolean {
  return stack.length > 0 || document.querySelector('[aria-modal="true"]') !== null;
}
