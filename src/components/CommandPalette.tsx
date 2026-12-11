/**
 * Палитра «Все инструменты» — Ctrl+K.
 *
 * Лента показывает то, чем пользуются каждый день; всё остальное живёт здесь.
 * Найти инструмент поиском быстрее, чем перебирать вкладки глазами, — при трёх
 * десятках инструментов это перестаёт быть вопросом вкуса.
 */

import clsx from 'clsx';
import { CornerDownLeft, Search } from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';

import { TABS, TOOLS, MODES, searchTools, type ToolInfo } from '../app/catalog';
import { useStore } from '../app/store';
import { useView } from '../app/view';
import { useLang } from '../lang/react';
import { useInsertImage, useLinkAddresses } from './Ribbon';
import { useFocusTrap } from './ui';

export function CommandPalette({
  open,
  onClose,
  onOpenOrganizer,
}: {
  open: boolean;
  onClose: () => void;
  /** Открыть окно «Органайзер страниц». */
  onOpenOrganizer: () => void;
}) {
  const { active, setTool } = useStore();
  const view = useView();
  const { t } = useLang();
  // Обработчики общие с лентой: правило работы одно и то же.
  const linkAddresses = useLinkAddresses();
  const insertImage = useInsertImage();
  const [query, setQuery] = useState('');
  const [cursor, setCursor] = useState(0);
  const input = useRef<HTMLInputElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const card = useRef<HTMLDivElement>(null);
  // Палитра появляется и исчезает мгновенно: её открывают горячей клавишей
  // и сразу печатают, поэтому любая анимация стоит прямо на первом символе.
  // Окна с анимацией — те, что человек открывает мышью и смотрит на них.
  const mounted = open;
  // Фокус остаётся в палитре и возвращается туда, откуда её открыли.
  useFocusTrap(card, mounted);

  const results = useMemo(
    // Поиск идёт по переводу, а `t` меняется вместе с языком: после переключения
    // языка список пересобирается, и старые надписи в нём не остаются.
    () => (query.trim() ? searchTools(query, t) : [...TOOLS, ...MODES]),
    [query, t],
  );

  useEffect(() => {
    if (open) {
      setQuery('');
      setCursor(0);
      // Фокус после отрисовки: иначе элемент ещё не в документе.
      window.setTimeout(() => input.current?.focus(), 0);
    }
  }, [open]);

  useEffect(() => {
    setCursor(0);
  }, [query]);

  // Выделенный пункт всегда должен быть виден при переборе стрелками.
  useEffect(() => {
    list.current
      ?.querySelector(`[data-index="${cursor}"]`)
      ?.scrollIntoView({ block: 'nearest' });
  }, [cursor]);

  if (!mounted) return null;

  const launch = (tool: ToolInfo) => {
    if (tool.needsDocument && !active) return;
    // «Заполнить формы» бесполезна там, где в документе нет полей.
    if (tool.action === 'form-fields' && !active?.info?.hasFormFields) return;
    // Режим указателя или правки — не панель: у них своего окошка нет, а
    // открытая панель инструмента с ним вместе горела бы двумя кнопками.
    if (tool.mode) {
      setTool(null);
      view.setTool(tool.mode);
    } else if (tool.editor) {
      setTool(null);
      // «Добавить правку» открывает и окно правок, и режим на листе — как на
      // ленте.
      if (tool.editor === 'review') view.setReviewOpen(true);
      view.toggleEditor(tool.editor);
    } else if (tool.action) {
      // Действия с ленты: обработчик один и тот же, его зовут и лента, и
      // палитра.
      if (tool.action === 'addresses') void linkAddresses();
      else if (tool.action === 'form-fields') view.setFormMode(!view.formMode);
      else if (tool.action === 'insert-image') insertImage();
    } else if (tool.window) onOpenOrganizer();
    // Панель инструмента — другой раздел: режим указателя из прошлого
    // раздела в нём только мешает.
    else {
      view.toggleEditor(null);
      setTool(tool.id);
    }
    onClose();
  };

  const onKeyDown = (event: React.KeyboardEvent) => {
    if (event.key === 'Escape') {
      onClose();
    } else if (event.key === 'ArrowDown') {
      event.preventDefault();
      setCursor((index) => Math.min(index + 1, results.length - 1));
    } else if (event.key === 'ArrowUp') {
      event.preventDefault();
      setCursor((index) => Math.max(index - 1, 0));
    } else if (event.key === 'Enter') {
      event.preventDefault();
      const tool = results[cursor];
      if (tool) launch(tool);
    }
  };

  return (
    <div
      className="fixed inset-0 z-40 flex items-start justify-center bg-black/50 pt-24 backdrop-blur-sm"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) onClose();
      }}
    >
      <div
        ref={card}
        role="dialog"
        aria-modal="true"
        aria-label={t('shell.palette.ariaLabel')}
        tabIndex={-1}
        className="flex max-h-[60vh] w-[560px] flex-col overflow-hidden rounded-xl border border-line-mid bg-base shadow-2xl"
        onKeyDown={onKeyDown}
      >
        <div className="flex shrink-0 items-center gap-2 border-b border-line px-3 py-2.5">
          <Search className="h-4 w-4 shrink-0 text-faint" />
          <input
            ref={input}
            role="combobox"
            aria-expanded
            aria-controls="palette-list"
            aria-autocomplete="list"
            aria-activedescendant={results.length > 0 ? `palette-option-${cursor}` : undefined}
            value={query}
            onChange={(event) => setQuery(event.target.value)}
            placeholder={t('shell.palette.placeholder')}
            className="flex-1 bg-transparent text-sm text-primary outline-none placeholder:text-faint"
          />
          <kbd className="shrink-0 rounded bg-panel px-1.5 py-0.5 text-[10px] text-muted">
            Esc
          </kbd>
        </div>

        <div
          ref={list}
          id="palette-list"
          role="listbox"
          aria-label={t('shell.palette.listLabel')}
          className="min-h-0 flex-1 overflow-y-auto py-1"
        >
          {results.length === 0 && (
            <p className="px-4 py-8 text-center text-xs text-faint">
              {t('shell.palette.empty')}
            </p>
          )}

          {results.map((tool, index) => {
            const Icon = tool.icon;
            // «Заполнить формы» — только там, где в документе есть поля.
            const blocked =
              (tool.needsDocument && !active) ||
              (tool.action === 'form-fields' && !active?.info?.hasFormFields);
            const tab = TABS.find((item) => item.id === tool.tab);
            return (
              <button
                key={tool.id}
                type="button"
                role="option"
                id={`palette-option-${index}`}
                aria-selected={cursor === index}
                data-index={index}
                onMouseEnter={() => setCursor(index)}
                onClick={() => launch(tool)}
                disabled={blocked}
                className={clsx(
                  'flex w-full items-center gap-3 px-3 py-2 text-left transition-colors',
                  blocked && 'cursor-not-allowed opacity-40',
                  cursor === index && !blocked && 'bg-panel',
                )}
              >
                <Icon className={clsx('h-4 w-4 shrink-0', tool.tone)} />
                <span className="min-w-0 flex-1">
                  <span className="block truncate text-xs font-medium text-primary">
                    {t(tool.title)}
                  </span>
                  <span className="block truncate text-[11px] text-muted">
                    {t(tool.description)}
                  </span>
                </span>
                <span className="shrink-0 rounded bg-panel px-1.5 py-0.5 text-[10px] text-muted">
                  {t(tab?.label ?? tool.group)}
                </span>
                {cursor === index && !blocked && (
                  <CornerDownLeft className="h-3.5 w-3.5 shrink-0 text-faint" />
                )}
              </button>
            );
          })}
        </div>

        <div className="shrink-0 border-t border-line px-3 py-1.5 text-[10px] text-faint">
          {t('shell.palette.footer')}
        </div>
      </div>
    </div>
  );
}
