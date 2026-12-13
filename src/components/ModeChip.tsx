/**
 * Чип активного режима в строке вкладок ленты.
 *
 * Он отвечает на три вопроса сразу: какой режим включён (значок и название),
 * что делает в нём мышь (пояснение по наведению) и как его настроить
 * (режимы работы функции рядом с чипом, редкие настройки — в меню под ним).
 *
 * Раньше эти ответы стояли в разных местах. Режим, его настройки и
 * пояснение жили в полосе над листом, а чип в ленте знал только название:
 * человек уходил на другую вкладку и терял и настройки, и пояснение, а
 * полоса над листом занимала место, которого листу не хватало. Теперь всё
 * это в чипе, и над листом остаётся только то, что относится к самому листу.
 *
 * Пояснение по наведению открывается вниз: чип стоит под верхним краем
 * окна, и подсказка над ним обрезалась границей окна — текст нельзя было
 * прочитать.
 *
 * Режимы работы функции — рядом с чипом, а не в меню: у «Текста» это рамка
 * или «машинка», и выбор между ними должен быть виден сразу.
 *
 * Настройки режима живут здесь же, а не в ленте: «Только текст» и «Свободно»
 * у маркера — это не оформление, а сам режим, и держать его в группе
 * «Оформление» было не по месту: цвет штриха и способ подсветки стояли рядом
 * и значили разное.
 */

import clsx from 'clsx';
import { ChevronDown, Link2, LogOut } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';

import * as api from '../api/client';
import { activeMode } from '../app/modes';
import { useStore } from '../app/store';
import { useView, type EditorOnPage } from '../app/view';
import { useLang } from '../lang/react';
import { Dropdown, Segmented, Tooltip, usePresence } from './ui';

export function ModeChip() {
  const view = useView();
  const { active } = useStore();
  const { t } = useLang();
  const mode = activeMode(view);
  const [open, setOpen] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  // Меню гаснет перед уходом: исчезновение за один кадр читается как обрыв.
  const { mounted, leaving } = usePresence(open, 120);

  // Меню закрывается щелчком мимо и Escape. Escape ловится на фазе
  // перехвата: сначала закрывается меню, режим остаётся — иначе одно
  // нажатие выключало бы и меню, и режим сразу.
  useEffect(() => {
    if (!open) return;
    const away = (event: PointerEvent) => {
      const target = event.target as HTMLElement | null;
      // Список «Не влезло…» живёт в портале, то есть вне чипа: щелчок по
      // нему — не «мимо», иначе меню закрылось бы прежде, чем пункт выбрали.
      if (target?.closest?.('[data-floating-list]')) return;
      if (!box.current?.contains(target as Node)) setOpen(false);
    };
    const escape = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      event.preventDefault();
      event.stopPropagation();
      setOpen(false);
    };
    document.addEventListener('pointerdown', away, true);
    document.addEventListener('keydown', escape, true);
    return () => {
      document.removeEventListener('pointerdown', away, true);
      document.removeEventListener('keydown', escape, true);
    };
  }, [open]);

  // Escape выключает временный режим. Пока документ открыт, этим занимается
  // просмотрщик: у него свои черновики (рамка, пометка, ссылка), и сначала
  // закрывают их. Без документа черновиков нет, а выйти из режима больше
  // нечем — и кнопка режима на ленте второй раз только выключала бы его.
  useEffect(() => {
    if (active?.info) return;
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || !mode.temporary) return;
      if (view.tool === 'edit') view.toggleEditor(null);
      else view.setTool('select');
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [active?.info, mode.temporary, view]);

  const leave = () => {
    setOpen(false);
    if (view.tool === 'edit') view.toggleEditor(null);
    else view.setTool('select');
  };

  const Icon = mode.icon;

  // «Рука» и «Выделение» — обычное состояние, а не режим: выходить из них
  // некуда, и меню у чипа не для чего.
  const chip = mode.temporary ? (
    <button
      type="button"
      aria-haspopup="dialog"
      aria-expanded={open}
      onClick={() => setOpen((value) => !value)}
      className="flex items-center gap-1.5 rounded-full bg-accent-soft px-2.5 py-1 text-[11px] font-medium text-accent-soft-fg transition-colors hover:bg-accent/25"
    >
      <Icon className="h-3.5 w-3.5" />
      {t(mode.label)}
      <ChevronDown className={clsx('h-3 w-3 transition-transform', open && 'rotate-180')} />
    </button>
  ) : (
    <span className="flex items-center gap-1.5 rounded-full bg-accent-soft px-2.5 py-1 text-[11px] font-medium text-accent-soft-fg">
      <Icon className="h-3.5 w-3.5" />
      {t(mode.label)}
    </span>
  );

  return (
    <div className="flex shrink-0 items-center gap-2">
      {/* Режимы работы функции — рядом с чипом, а не в меню под ним. У «Текста»
          это рамка или «машинка», у маркера — «Только текст» или «Свободно»:
          выбор между ними виден сразу, а не после щелчка по меню. */}
      {mode.variant !== 'none' && (
        <ModeVariants mode={mode.variant} editor={mode.editor} />
      )}

      <div ref={box} className="relative shrink-0">
        {/* Пояснение — по наведению на кнопку активной функции. Открывается
            вниз: чип стоит под верхним краем окна, и подсказка над ним
            обрезалась границей окна — половину текста не было видно.
            Выключается тумблером настроек сама подсказка, поэтому здесь
            условия нет. */}
        <Tooltip
          label={t(mode.hint)}
          side="bottom"
          align="right"
          wrap
          disabled={open}
          className="shrink-0"
        >
          {chip}
        </Tooltip>

        {mounted && (
          <div
            role="dialog"
            aria-label={t('shell.modeChip.settings')}
            className={clsx(
              'absolute right-0 top-full z-30 mt-1.5 w-72 rounded-lg border border-line-mid bg-base p-2 shadow-2xl shadow-black/60',
              leaving ? 'mp-anim-fade-out' : 'mp-anim-fade',
            )}
          >
            <ModeOptions mode={mode.variant} editor={mode.editor} />

            {mode.temporary && (
              <>
                {mode.variant !== 'none' && (
                  <span className="my-2 block border-t border-line" />
                )}
                <button
                  type="button"
                  onClick={leave}
                  className="flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left text-[11px] text-secondary transition-colors hover:bg-panel hover:text-primary"
                >
                  <LogOut className="h-3.5 w-3.5" />
                  {t('shell.modeChip.exit')}
                </button>
              </>
            )}
          </div>
        )}
      </div>
    </div>
  );
}

/**
 * Режимы работы функции — переключатель рядом с чипом.
 *
 * У каждой функции свой набор: у «Текста» это рамка или «машинка», у маркера —
 * прилипает ли подсветка к тексту или красит протянутое.
 */
function ModeVariants({
  mode,
  editor,
}: {
  mode: 'block' | 'highlight' | 'link' | 'qr' | 'replace';
  editor?: EditorOnPage;
}) {
  if (mode === 'block' && editor) return <BlockVariants editor={editor} />;
  if (mode === 'replace' && editor) return <ReplaceVariants editor={editor} />;
  if (mode === 'qr') return <QrVariants />;
  if (mode === 'link') return <LinkVariants />;
  return <HighlightVariants />;
}

/**
 * Кнопка «Сохранить ссылками» — рядом с чипом, в режиме QR-кодов.
 *
 * Найденные коды становятся в документе настоящими гиперссылками: по контуру
 * каждого кода пишется аннотация `/Link`, и по коду можно перейти в любой
 * читалке — не только в этом приложении.
 *
 * Правка идёт «на месте»: документ переоткрывается на результат, а на диск
 * его переносит «Сохранить». Так же работают все остальные правки листа.
 */
function QrVariants() {
  const view = useView();
  const { active, notify, editInPlace } = useStore();
  const { t } = useLang();
  const [busy, setBusy] = useState(false);
  const hits = view.qrHits;
  const page = view.qrDraft?.page ?? null;

  const save = async () => {
    if (!active || page === null || hits.length === 0 || busy) return;
    const geometry = active.info?.pages[page - 1];
    if (!geometry) {
      notify({
        kind: 'error',
        title: t('shell.modeChip.qr.unknownPage'),
        detail: t('shell.modeChip.qr.unknownPageDetail'),
      });
      return;
    }
    // Открывать можно только http, https и почту: код может нести что угодно,
    // а ссылка в документе — это действие по щелчку.
    const items = hits
      .filter((hit) => /^(https?:\/\/|mailto:)/i.test(hit.value.trim()))
      .map((hit) => ({
        page,
        rect: {
          left: hit.x * geometry.widthPt,
          top: hit.y * geometry.heightPt,
          width: hit.width * geometry.widthPt,
          height: hit.height * geometry.heightPt,
        },
        uri: hit.value.trim(),
      }));
    if (items.length === 0) {
      notify({
        kind: 'error',
        title: t('shell.modeChip.qr.noLinks'),
        detail: t('shell.modeChip.qr.noLinksDetail'),
      });
      return;
    }

    setBusy(true);
    let written = 0;
    const done = await editInPlace(active, t('shell.modeChip.qr.task'), async (source, output) => {
      const report = await api.qrSaveLinks(source, items, output);
      written = items.length;
      return report;
    });
    setBusy(false);
    if (done) {
      notify({
        kind: 'success',
        title: t('shell.modeChip.qr.doneTitle'),
        detail:
          written === found
            ? t('shell.modeChip.qr.doneDetail', { count: written })
            : t('shell.modeChip.qr.donePartial', { count: written, total: found }),
      });
    }
  };

  const found = hits.length;
  return (
    <Tooltip
      wrap
      className="shrink-0"
      label={
        found === 0
          ? t('shell.modeChip.qr.emptyHint')
          : t('shell.modeChip.qr.saveHint')
      }
    >
      <button
        type="button"
        onClick={() => void save()}
        disabled={busy || found === 0}
        className={clsx(
          'flex shrink-0 items-center gap-1.5 rounded-full border border-line-mid px-2.5 py-1 text-[11px] font-medium transition-colors',
          found === 0
            ? 'cursor-not-allowed text-muted opacity-50'
            : 'text-secondary hover:border-accent-strong hover:bg-accent-soft hover:text-accent-soft-fg',
        )}
      >
        <Link2 className="h-3.5 w-3.5" />
        {t('shell.modeChip.saveAsLinks')}
        {found > 0 && <span className="tabular-nums text-faint">{found}</span>}
      </button>
    </Tooltip>
  );
}

/**
 * Настройки режима в меню под чипом.
 *
 * Переключатель режимов работы функции стоит рядом с чипом, а не здесь: его
 * видно сразу, и в меню остаётся то, что меняют редко.
 */
function ModeOptions({
  mode,
  editor,
}: {
  mode: 'block' | 'highlight' | 'link' | 'qr' | 'replace' | 'none';
  editor?: EditorOnPage;
}) {
  if (mode === 'block' && editor) return <BlockOptions editor={editor} />;
  return null;
}

/** Что выделяет «Правка текста»: абзац целиком или одну строку. */
function ReplaceVariants({ editor }: { editor: EditorOnPage }) {
  const view = useView();
  const { t } = useLang();
  const kind = editor.options.selection ?? 'paragraph';

  const choose = (next: 'paragraph' | 'line') => {
    if (next === kind) return;
    // Открытая рамка к смене режима отношения не имеет: её сбрасывают.
    view.setEditorOnPage({
      ...editor,
      draft: null,
      options: { ...editor.options, selection: next },
    });
  };

  return (
    <Segmented
      size="sm"
      ariaLabel={t('shell.modeChip.replace.ariaLabel')}
      value={kind}
      onChange={choose}
      options={[
        {
          value: 'paragraph',
          label: t('shell.modeChip.replace.paragraph'),
          hint: t('shell.modeChip.replace.paragraphHint'),
        },
        {
          value: 'line',
          label: t('shell.modeChip.replace.line'),
          hint: t('shell.modeChip.replace.lineHint'),
        },
      ]}
    />
  );
}

/** Как набирают новый текст: рамка или «машинка». */
function BlockVariants({ editor }: { editor: EditorOnPage }) {
  const view = useView();
  const { t } = useLang();
  const kind = editor.options.blockStyle;

  const choose = (next: 'frame' | 'typewriter') => {
    if (next === kind) return;
    // Протянутая рамка к «машинке» отношения не имеет: там курсор ставят
    // щелчком, и поле растёт под текст. Старую рамку сбрасываем.
    view.setEditorOnPage({
      ...editor,
      draft: null,
      options: { ...editor.options, blockStyle: next },
    });
  };

  return (
    <Segmented
      size="sm"
      ariaLabel={t('shell.modeChip.block.ariaLabel')}
      value={kind}
      onChange={choose}
      options={[
        {
          value: 'frame',
          label: t('shell.modeChip.block.frame'),
          hint: t('shell.modeChip.block.frameHint'),
        },
        {
          value: 'typewriter',
          label: t('shell.modeChip.block.typewriter'),
          hint: t('shell.modeChip.block.typewriterHint'),
        },
      ]}
    />
  );
}

/** Как ведёт себя маркер: липнет к тексту или красит протянутое. */
function HighlightVariants() {
  const view = useView();
  const { t } = useLang();
  const current = view.markupStyle.highlightMode;
  return (
    <Segmented
      size="sm"
      ariaLabel={t('shell.modeChip.highlight.ariaLabel')}
      value={current}
      onChange={(mode) => view.setMarkupStyle({ highlightMode: mode })}
      options={[
        {
          value: 'text',
          label: t('shell.modeChip.highlight.text'),
          hint: t('shell.modeChip.highlight.textHint'),
        },
        {
          value: 'area',
          label: t('shell.modeChip.highlight.area'),
          hint: t('shell.modeChip.highlight.areaHint'),
        },
      ]}
    />
  );
}

/** Как ставят ссылку: по выделенному тексту или протянутой рамкой. */
function LinkVariants() {
  const view = useView();
  const { t } = useLang();
  const current = view.markupStyle.linkMode;
  return (
    <Segmented
      size="sm"
      ariaLabel={t('shell.modeChip.link.ariaLabel')}
      value={current}
      onChange={(mode) => view.setMarkupStyle({ linkMode: mode })}
      options={[
        {
          value: 'text',
          label: t('shell.modeChip.link.text'),
          hint: t('shell.modeChip.link.textHint'),
        },
        {
          value: 'area',
          label: t('shell.modeChip.link.area'),
          hint: t('shell.modeChip.link.areaHint'),
        },
      ]}
    />
  );
}

/**
 * Что делать с текстом, который не влез. У рамки строки переносятся и растут
 * вместе с ней, а «машинка» пишет строки по Enter — ей настройка и нужна.
 */
function BlockOptions({ editor }: { editor: EditorOnPage }) {
  const view = useView();
  const { t } = useLang();
  const kind = editor.options.blockStyle;

  if (kind !== 'typewriter') return null;

  return (
    <Dropdown
      value={editor.options.overflow}
      onChange={(overflow) =>
        view.setEditorOnPage({ ...editor, options: { ...editor.options, overflow } })
      }
      options={[
        { value: 'new-pages', label: t('shell.modeChip.overflow.newPages') },
        { value: 'clip', label: t('shell.modeChip.overflow.clip') },
      ]}
      title={t('shell.modeChip.overflow.title')}
      className="flex h-7 w-full items-center gap-1 rounded border border-line-input bg-panel px-2 text-left text-[11px] text-primary outline-none focus-visible:border-line-strong"
    />
  );
}
