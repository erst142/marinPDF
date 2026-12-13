/**
 * Заполнение форм: поля `/AcroForm` поверх листа.
 *
 * Ядро отдаёт поля документа — рамку на странице, вид и параметры, — а
 * интерфейс показывает их настоящими элементами управления: текстовое
 * поле, флажок, переключатель, список. Значение уходит обратно тем же
 * `saveFormFields`, что и в ядре.
 *
 * Поля читаются для активного документа и перечитываются после каждой
 * записи: правка меняет путь документа, а путь — единственная зависимость
 * чтения. Поэтому после «Сохранить» значения на экране те же, что в файле.
 *
 * Порядок полей — тот, что вернуло ядро: сверху вниз, слева направо.
 * Переход по Tab идёт по нему же, и переключатели одной группы считаются
 * одной остановкой: иначе Tab прыгал бы по кругу внутри группы.
 *
 * ## Незаписанное значение — тоже правка
 *
 * Пока значения не записаны в документ, они лежат здесь, по идентификатору
 * вкладки: переключение на соседний документ их не стирает. Стор узнаёт о них
 * через `registerUnsaved` — иначе закрытие вкладки прошло бы молча, а поля
 * пропали бы вместе с ней. Перед закрытием и сохранением стор зовёт
 * `registerWriteBack`: значения ложатся в документ, и «Сохранить» пишет их
 * уже в файл.
 */

import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from 'react';

import * as api from '../api/client';
import type { FormFieldDto } from '../api/types';
import { useLang } from '../lang/react';
import { useStore, type WriteBack } from './store';
import { createTextHistory, type TextHistory } from './textundo';
import { useView } from './view';

/** Включено ли состояние «включено» у кнопки. */
export function formValueOn(value: string | undefined): boolean {
  const trimmed = (value ?? '').trim();
  return trimmed !== '' && trimmed.toLowerCase() !== 'off' && trimmed.toLowerCase() !== 'false';
}

interface FormsValue {
  /** Поля активного документа. */
  fields: FormFieldDto[];
  loading: boolean;
  /** Значения полей: идентификатор виджета — значение. */
  values: Record<string, string>;
  /** Что человек изменил. */
  dirty: boolean;
  saving: boolean;
  /** Записать значение поля. */
  setValue: (id: string, value: string) => void;
  /** Отменить набор в поле: вернуть прежнее значение. */
  undoValue: (id: string) => boolean;
  /** Вернуть отменённое в поле. */
  redoValue: (id: string) => boolean;
  /** Записать изменённые поля в документ. */
  save: () => Promise<boolean>;
  /** Соседнее поле по порядку — для перехода по Tab. */
  tabTarget: (from: string, back: boolean) => string | null;
  /** Пометить элемент поля: на него можно перевести фокус. */
  register: (id: string, element: HTMLElement | null) => void;
  /** Перевести фокус на поле. */
  focusField: (id: string) => void;
}

/**
 * Незаписанные значения полей — по документу.
 *
 * Ключ — идентификатор вкладки, значение — поля, которые человек изменил.
 */
type PendingByDocument = Record<string, Record<string, string>>;

const FormsContext = createContext<FormsValue | null>(null);

/** Значения полей ровно таковы, как они лежат в файле. */
function initialValues(fields: FormFieldDto[]): Record<string, string> {
  const values: Record<string, string> = {};
  for (const field of fields) values[field.id] = field.value ?? '';
  return values;
}

/**
 * Остановки табуляции.
 *
 * У группы переключателей остановка одна: та, что отмечена. Иначе Tab
 * проходил бы по всем кнопкам группы подряд — а человек ждёт перехода к
 * следующему полю.
 */
function tabStops(fields: FormFieldDto[], values: Record<string, string>): string[] {
  const groups = new Map<string, string[]>();
  for (const field of fields) {
    if (field.fieldType !== 'radio') continue;
    const list = groups.get(field.name) ?? [];
    list.push(field.id);
    groups.set(field.name, list);
  }

  const stops: string[] = [];
  const seen = new Set<string>();
  for (const field of fields) {
    // Поле только для чтения не получает фокус: его нельзя изменить.
    if (field.readOnly) continue;
    if (field.fieldType === 'radio') {
      if (seen.has(field.name)) continue;
      seen.add(field.name);
      const members = groups.get(field.name) ?? [];
      const chosen = members.find((id) => formValueOn(values[id]));
      stops.push(chosen ?? field.id);
      continue;
    }
    stops.push(field.id);
  }
  return stops;
}

export function FormsProvider({ children }: { children: ReactNode }) {
  const { t } = useLang();
  const { active, documents, editInPlace, notify, registerWriteBack, registerUnsaved } =
    useStore();
  const view = useView();
  const [fields, setFields] = useState<FormFieldDto[]>([]);
  const [values, setValues] = useState<Record<string, string>>({});
  // Незаписанные значения — по документу: переключение вкладок не должно
  // стирать то, что человек ввёл.
  const [pending, setPendingState] = useState<PendingByDocument>({});
  const [loading, setLoading] = useState(false);
  const [saving, setSaving] = useState(false);
  const registry = useRef(new Map<string, HTMLElement>());
  // Документ, о котором уже сказали: после записи путь меняется, а
  // сообщение повторяться не должно.
  const announced = useRef<string | null>(null);

  // Незаписанные значения — «на сейчас», не дожидаясь перерисовки: стор зовёт
  // запись и спрашивает о правках между рендерами.
  const latest = useRef<PendingByDocument>({});
  const setPending = useCallback((change: (current: PendingByDocument) => PendingByDocument) => {
    const next = change(latest.current);
    if (next === latest.current) return;
    latest.current = next;
    setPendingState(next);
  }, []);

  /** Забыть значения документа: они записаны или документ закрыт. */
  const forget = useCallback(
    (id: string) => {
      setPending((current) => {
        if (!current[id]) return current;
        const next = { ...current };
        delete next[id];
        return next;
      });
    },
    [setPending],
  );

  // Документы — по ссылке: запись продолжается после `await`, а вкладку тем
  // временем могли закрыть.
  const documentsRef = useRef(documents);
  documentsRef.current = documents;

  const path = active?.info ? active.path : null;
  const password = active?.password ?? null;
  const docId = active?.id ?? null;
  const setFormMode = view.setFormMode;

  useEffect(() => {
    if (!path) {
      setFields([]);
      setValues({});
      return;
    }
    let cancelled = false;
    setLoading(true);
    api
      .getFormFields({ path, pages: null, password })
      .then((list) => {
        if (cancelled) return;
        setFields(list);
        // Значения из файла — и те, что человек ввёл, но ещё не записал:
        // переключение вкладок не должно стирать его работу.
        setValues({ ...initialValues(list), ...(latest.current[docId ?? ''] ?? {}) });
        if (announced.current === docId) return;
        announced.current = docId;
        if (list.length > 0) {
          setFormMode(true);
          notify({
            kind: 'success',
            title: t('editor.forms.fields.title'),
            detail: t('editor.forms.fields.detail'),
          });
        } else {
          setFormMode(false);
        }
      })
      .catch(() => {
        if (cancelled) return;
        setFields([]);
        setValues({});
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [path, password, docId, notify, setFormMode, t]);

  // История набора по полю: своя отмена браузера в контролируемом поле не
  // работает, а значения живут здесь — значит, и история здесь.
  const history = useRef(new Map<string, TextHistory>());
  // Текущие значения — по ссылке: `setValue` должен знать прежнее значение,
  // а состояние обновится только после рендера.
  const valuesRef = useRef(values);
  valuesRef.current = values;

  const applyValue = useCallback(
    (id: string, value: string) => {
      setValues((current) => ({ ...current, [id]: value }));
      if (!docId) return;
      setPending((current) => ({
        ...current,
        [docId]: { ...(current[docId] ?? {}), [id]: value },
      }));
    },
    [docId, setPending],
  );

  /** История набора поля: своя на каждый идентификатор. */
  const historyOf = useCallback((id: string) => {
    const entry = history.current.get(id);
    if (entry) return entry;
    const created = createTextHistory();
    history.current.set(id, created);
    return created;
  }, []);

  const setValue = useCallback(
    (id: string, value: string) => {
      // Прежнее значение уходит в историю: по нему отмена вернёт поле назад.
      historyOf(id).record(valuesRef.current[id] ?? '', value);
      applyValue(id, value);
    },
    [applyValue, historyOf],
  );

  /** Отменить набор в поле. */
  const undoValue = useCallback(
    (id: string) => {
      const entry = history.current.get(id);
      if (!entry) return false;
      const previous = entry.undo(valuesRef.current[id] ?? '');
      if (previous === undefined) return false;
      applyValue(id, previous);
      return true;
    },
    [applyValue],
  );

  /** Вернуть отменённое в поле. */
  const redoValue = useCallback(
    (id: string) => {
      const entry = history.current.get(id);
      if (!entry) return false;
      const next = entry.redo(valuesRef.current[id] ?? '');
      if (next === undefined) return false;
      applyValue(id, next);
      return true;
    },
    [applyValue],
  );

  /**
   * Записать значения полей документа в сам документ.
   *
   * `quiet` — запись без сообщения о ходе работы: дописывает стор, когда ждать
   * нельзя, и лента новостей на каждое поле тут лишняя.
   */
  const write = useCallback(
    async (id: string, quiet: boolean): Promise<boolean> => {
      const pairs = Object.entries(latest.current[id] ?? {}).map(([field, value]) => ({
        id: field,
        value,
      }));
      if (pairs.length === 0) return true;
      const doc = documentsRef.current.find((item) => item.id === id);
      // Вкладку закрыли — записывать некуда.
      if (!doc) return true;
      if (!doc.info) return false;
      const done = await editInPlace(
        doc,
        t('editor.forms.fill.title'),
        (source, output) => api.saveFormFields(source, pairs, output),
        quiet ? { quiet: true } : undefined,
      );
      if (!done) return false;
      // Записанные значения лежат в файле — незаписанными они больше не считаются.
      forget(id);
      return true;
    },
    [editInPlace, forget, t],
  );

  const save = useCallback(async () => {
    if (!active) return false;
    if (Object.keys(latest.current[active.id] ?? {}).length === 0) return true;
    setSaving(true);
    try {
      const done = await write(active.id, false);
      if (done) {
        notify({
          kind: 'success',
          title: t('editor.forms.filled.title'),
          detail: t('editor.forms.filled.detail'),
        });
      }
      return done;
    } finally {
      setSaving(false);
    }
  }, [active, notify, write, t]);

  // Стор зовёт запись сам, когда ждать нельзя: перед вопросом о закрытии
  // вкладки и перед сохранением файла. Без этого значения полей пропали бы
  // вместе с вкладкой, а вопрос «сохранить?» был бы про другую правку.
  const writeRef = useRef(write);
  writeRef.current = write;

  const flush = useCallback<WriteBack>(
    (id) =>
      writeRef.current(id, true).then(
        (ok) => ok,
        () => false,
      ),
    [],
  );

  useEffect(() => registerWriteBack(flush), [flush, registerWriteBack]);

  // Знает ли стор, что в документе есть незаписанные значения полей: без этого
  // признака закрытие вкладки прошло бы молча.
  const probe = useCallback((id: string) => Object.keys(latest.current[id] ?? {}).length > 0, []);

  useEffect(() => registerUnsaved(probe), [probe, registerUnsaved]);

  // Закрытая вкладка уносит свои значения с собой: иначе карта росла бы, а
  // старые значения могли бы выскочить в другом документе.
  useEffect(() => {
    const open = new Set(documents.map((doc) => doc.id));
    setPending((current) => {
      const next: PendingByDocument = {};
      let changed = false;
      for (const [id, values] of Object.entries(current)) {
        if (open.has(id)) next[id] = values;
        else changed = true;
      }
      return changed ? next : current;
    });
  }, [documents, setPending]);

  const stops = useMemo(() => tabStops(fields, values), [fields, values]);

  const tabTarget = useCallback(
    (from: string, back: boolean) => {
      const index = stops.indexOf(from);
      if (index < 0) return null;
      const next = back ? index - 1 : index + 1;
      return stops[next] ?? null;
    },
    [stops],
  );

  const register = useCallback((id: string, element: HTMLElement | null) => {
    if (element) registry.current.set(id, element);
    else registry.current.delete(id);
  }, []);

  const focusField = useCallback((id: string) => {
    registry.current.get(id)?.focus();
  }, []);

  const value = useMemo<FormsValue>(
    () => ({
      fields,
      loading,
      values,
      dirty: Object.keys(pending[docId ?? ''] ?? {}).length > 0,
      saving,
      setValue,
      undoValue,
      redoValue,
      save,
      tabTarget,
      register,
      focusField,
    }),
    [
      fields,
      loading,
      values,
      pending,
      docId,
      saving,
      setValue,
      undoValue,
      redoValue,
      save,
      tabTarget,
      register,
      focusField,
    ],
  );

  return <FormsContext.Provider value={value}>{children}</FormsContext.Provider>;
}

export function useForms(): FormsValue {
  const value = useContext(FormsContext);
  if (!value) throw new Error('useForms используется вне FormsProvider');
  return value;
}
