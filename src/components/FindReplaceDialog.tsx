/**
 * Поиск и замена текста в PDF.
 *
 * Ищет по строкам текстового слоя: строка приходит из файла вместе со своим
 * шрифтом, и замена идёт через `editor_replace_line` — переписывается только
 * сама строка, а шрифт документа, разрядка и разбивка на строки остаются.
 *
 * «Заменить всё» отдаёт замену ядру целиком: документ читается и пишется один
 * раз, а не по разу на каждое совпадение.
 */
import { useCallback, useState } from 'react';
import { Replace } from 'lucide-react';

import * as api from '../api/client';
import type { TextReplaceReport } from '../api/types';
import { useStore } from '../app/store';
import { undoInField, useTextHistory } from '../app/textundo';
import { useView } from '../app/view';
import { useLang } from '../lang/react';
import { Button, Checkbox, Dialog, Field, TextInput, useExit } from './ui';

/** Совпадение: строка страницы и место в ней. */
interface Match {
  /** Номер строки на странице. */
  line: number;
  /** Текст строки целиком. */
  text: string;
  /** Начало совпадения в строке, в знаках. */
  start: number;
  /** Длина совпадения, в знаках. */
  length: number;
}

/**
 * Все совпадения в строке.
 *
 * Сравнение идёт по знакам, а не по подстроке: смена регистра меняет длину
 * строки, и места совпадений после этого поехали бы.
 */
function findInLine(
  text: string,
  needle: string,
  caseSensitive: boolean,
): { start: number; length: number }[] {
  const out: { start: number; length: number }[] = [];
  if (!needle) return out;
  const hay = [...text];
  const ned = [...needle];
  if (ned.length > hay.length) return out;
  const same = (a: string, b: string) =>
    caseSensitive ? a === b : a.toLowerCase() === b.toLowerCase();
  for (let at = 0; at + ned.length <= hay.length; at += 1) {
    let hit = true;
    for (let i = 0; i < ned.length; i += 1) {
      if (!same(hay[at + i], ned[i])) {
        hit = false;
        break;
      }
    }
    if (hit) {
      out.push({ start: at, length: ned.length });
      at += ned.length - 1;
    }
  }
  return out;
}

export function FindReplaceDialog({ onClose }: { onClose: () => void }) {
  const { t } = useLang();
  const { active, editInPlace, notify } = useStore();
  const view = useView();
  // Родитель убирает окно сам, поэтому закрытие отложено: сначала гаснет
  // карточка, и только потом окно исчезает.
  const { closing, requestExit } = useExit();
  const close = useCallback(() => requestExit(onClose), [requestExit, onClose]);

  const [find, setFind] = useState('');
  const [replacement, setReplacement] = useState('');
  // История набора: своя отмена браузера в контролируемом поле не работает.
  const findHistory = useTextHistory();
  const replaceHistory = useTextHistory();
  const [caseSensitive, setCaseSensitive] = useState(false);
  const [wholeDocument, setWholeDocument] = useState(false);
  const [matches, setMatches] = useState<Match[]>([]);
  const [current, setCurrent] = useState(0);
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<string | null>(null);

  const page = view.page;

  /** Ищет совпадения на текущей странице. */
  const search = useCallback(async () => {
    if (!active || !find) {
      setMatches([]);
      return;
    }
    setBusy(true);
    setFailure(null);
    try {
      const lines = await api.editorListLines(
        { path: active.path, pages: null, password: active.password ?? null },
        page,
      );
      const found: Match[] = [];
      for (const line of lines.lines) {
        for (const hit of findInLine(line.text, find, caseSensitive)) {
          found.push({ line: line.index, text: line.text, start: hit.start, length: hit.length });
        }
      }
      setMatches(found);
      setCurrent(0);
    } catch (error) {
      setFailure(error instanceof api.CoreFailure ? error.message : String(error));
    } finally {
      setBusy(false);
    }
  }, [active, find, caseSensitive, page]);

  /** Меняет одно совпадение: строка переписывается целиком. */
  const replaceOne = useCallback(async () => {
    const match = matches[current];
    if (!active || !match) return;
    const chars = [...match.text];
    const next =
      chars.slice(0, match.start).join('') +
      replacement +
      chars.slice(match.start + match.length).join('');
    setBusy(true);
    try {
      await editInPlace(
        active,
        t('editor.find.replaceOne'),
        async (src, output) => {
          await api.editorReplaceLine(
            src,
            { page, line: match.line, expected: match.text, text: next },
            output,
          );
        },
        { pages: [page] },
      );
    } finally {
      setBusy(false);
    }
    await search();
  }, [active, matches, current, replacement, page, editInPlace, t, search]);

  /** Меняет все совпадения: документ читается и пишется один раз. */
  const replaceAll = useCallback(async () => {
    if (!active || !find) return;
    setBusy(true);
    let report: TextReplaceReport | null = null;
    try {
      await editInPlace(
        active,
        t('editor.find.replaceAll'),
        async (src, output) => {
          report = await api.editorReplaceAllText(
            src,
            {
              page: wholeDocument ? 0 : page,
              find,
              replace: replacement,
              caseSensitive,
              all: true,
            },
            output,
          );
        },
        { pages: wholeDocument ? undefined : [page] },
      );
    } finally {
      setBusy(false);
    }
    const done = report as TextReplaceReport | null;
    if (done) {
      notify({
        kind: done.replaced > 0 ? 'success' : 'error',
        title: t('editor.find.done', { count: done.replaced }),
        detail: done.skipped > 0 ? t('editor.find.skipped', { count: done.skipped }) : undefined,
      });
    }
    await search();
  }, [active, find, replacement, caseSensitive, wholeDocument, page, editInPlace, notify, t, search]);

  const selected = matches[current];

  return (
    <Dialog
      title={t('editor.find.title')}
      description={t('editor.find.subtitle')}
      icon={<Replace className="h-5 w-5" />}
      maxWidth="max-w-xl"
      closing={closing}
      onClose={close}
      footer={
        <>
          <Button variant="primary" disabled={busy || !find} onClick={() => void search()}>
            {t('editor.find.search')}
          </Button>
          <Button disabled={busy || !selected} onClick={() => void replaceOne()}>
            {t('editor.find.replaceOne')}
          </Button>
          <Button disabled={busy || !find} onClick={() => void replaceAll()}>
            {t('editor.find.replaceAll')}
          </Button>
          <Button onClick={close}>{t('common.cancel')}</Button>
        </>
      }
    >
      <div className="flex flex-col gap-4">
        <Field label={t('editor.find.findLabel')} htmlFor="mp-find-field">
          <TextInput
            value={find}
            onChange={(next) => {
              findHistory.record(find, next);
              setFind(next);
            }}
            onKeyDown={(event) => {
              if (undoInField(event, findHistory, find, setFind)) return;
            }}
            placeholder={t('editor.find.findPlaceholder')}
          />
        </Field>
        <Field label={t('editor.find.replaceLabel')} htmlFor="mp-replace-field">
          <TextInput
            value={replacement}
            onChange={(next) => {
              replaceHistory.record(replacement, next);
              setReplacement(next);
            }}
            onKeyDown={(event) => {
              if (undoInField(event, replaceHistory, replacement, setReplacement)) return;
            }}
          />
        </Field>
        <Checkbox
          checked={caseSensitive}
          onChange={setCaseSensitive}
          label={t('editor.find.caseSensitive')}
        />
        <Checkbox
          checked={wholeDocument}
          onChange={setWholeDocument}
          label={t('editor.find.wholeDocument')}
          hint={t('editor.find.wholeDocumentHint')}
        />
        {failure && (
          <p className="rounded-lg border border-danger-line bg-danger-soft px-3 py-2 text-[11px] text-danger-fg">
            {failure}
          </p>
        )}
        <div>
          <p className="mb-1.5 text-[11px] text-muted">
            {matches.length > 0
              ? t('editor.find.matches', { current: current + 1, count: matches.length })
              : t('editor.find.none')}
          </p>
          {matches.length > 0 && (
            <ul className="max-h-44 space-y-0.5 overflow-y-auto">
              {matches.map((match, index) => (
                <li key={`${match.line}-${match.start}`}>
                  <button
                    type="button"
                    onClick={() => setCurrent(index)}
                    className={`w-full truncate rounded px-2 py-1 text-left text-xs transition-colors ${
                      index === current
                        ? 'bg-accent/15 text-primary'
                        : 'text-secondary hover:bg-panel hover:text-primary'
                    }`}
                  >
                    <span className="mr-2 text-[10px] text-faint">
                      {t('editor.find.line', { line: match.line + 1 })}
                    </span>
                    {[...match.text].slice(Math.max(0, match.start - 24), match.start).join('')}
                    <span className="rounded bg-accent/25 text-primary">
                      {[...match.text].slice(match.start, match.start + match.length).join('')}
                    </span>
                    {[...match.text]
                      .slice(match.start + match.length, match.start + match.length + 24)
                      .join('')}
                  </button>
                </li>
              ))}
            </ul>
          )}
        </div>
      </div>
    </Dialog>
  );
}
