/**
 * Панель форматирования текста.
 *
 * Одна на все места, где набирают на листе: всплывает над рамкой заметки, над
 * строкой, которую правят, и стоит в ленте на вкладке «Комментарии». Два
 * набора одних и тех же кнопок рано или поздно разошлись бы — в одном месте
 * появился бы курсив, в другом нет.
 *
 * Сама панель ничего не хранит: значение и изменение приходят снаружи
 * (`TextStyleBar`). У заметок это настройки в состоянии просмотра
 * (`NoteToolbar`), у правленой строки — её собственное оформление, взятое с
 * листа: Times New Roman 12 пт показывается как Times New Roman 12 пт.
 *
 * Гарнитур две группы: три обобщённые, которые ядро найдёт на любой машине,
 * и установленные в Windows — Times New Roman, Calibri и прочие с
 * кириллицей. Название в списке написано самим шрифтом: выбирают глазами.
 *
 * Нажатия на **кнопки** гасятся на `pointerdown`. Иначе поле ввода теряло
 * бы фокус при каждом нажатии на кнопку — курсор пропадал бы из текста,
 * который печатают. Но только на кнопки: гашёный `pointerdown` отменяет и
 * `mousedown`, а по нему список раскрывается и поле получает курсор. Так и
 * было — `hold` висел на всей панели, и список шрифтов не открывался вовсе,
 * в поле кегля нельзя было встать: панель выглядела рабочей, а шрифт не
 * менялся. Курсор в текст после выбора шрифта возвращает поле ввода
 * (`NoteComposer`).
 */

import clsx from 'clsx';
import {
  AlignCenter,
  AlignLeft,
  AlignRight,
  Bold,
  ChevronDown,
  Italic,
  StretchVertical,
} from 'lucide-react';
import { useEffect, useState, type ReactNode, type RefObject } from 'react';

import { GENERIC_FONTS, isGenericFont, useSystemFonts } from '../app/fonts';
import { FONT_SIZES } from '../app/hotkeys';
import {
  isTransparent,
  swatchBackground,
  useView,
  NOTE_BACKGROUNDS,
  NOTE_COLORS,
  NOTE_LINE_HEIGHTS,
  type TextAlign,
} from '../app/view';
import { useLang } from '../lang/react';
import { Dropdown, Tooltip, isComposingEvent, type DropdownOption } from './ui';

/**
 * Не даём полю ввода потерять фокус при нажатии на кнопку панели — в том
 * числе на кнопку списка шрифтов: свой список (`Dropdown`) раскрывается по
 * щелчку, а не по `mousedown`, и курсор остаётся в набираемом тексте. Поле
 * кегля и выбор цвета пропускаем: им нажатие нужно самим.
 */
export const hold = (event: React.PointerEvent) => {
  if ((event.target as HTMLElement).closest('select, input, label')) return;
  event.preventDefault();
};

/** Оформление текста, которое правит панель. */
export interface TextStyle {
  /** Обобщённая гарнитура (`sans`) или имя установленного шрифта. */
  font: string;
  size: number;
  bold: boolean;
  italic: boolean;
  color: string;
  align?: TextAlign;
  lineHeight?: number;
  background?: string;
}

/** Цвета текста в палитре правки — к цветам заметок добавлены типовые. */
const TEXT_COLORS = ['#000000', '#111827', '#b91c1c', '#c00000', '#1d4ed8', '#15803d', '#a16207', '#6b7280'] as const;

export function TextStyleBar({
  value,
  onChange,
  floating = false,
  align = true,
  lineHeight = true,
  background = true,
  fontRef,
  colors = TEXT_COLORS,
}: {
  value: TextStyle;
  onChange: (change: Partial<TextStyle>) => void;
  floating?: boolean;
  /** Показывать выравнивание, интервал и подложку: у одной строки их нет. */
  align?: boolean;
  lineHeight?: boolean;
  background?: boolean;
  /** Список гарнитур — чтобы Ctrl+D мог его открыть. */
  fontRef?: RefObject<HTMLButtonElement | null>;
  colors?: readonly string[];
}) {
  const { t } = useLang();
  const installed = useSystemFonts();
  // Выбранный шрифт мог пропасть из системы — оставляем его в списке, иначе
  // список показал бы чужое имя, а текст писался бы выбранным.
  const missing = !isGenericFont(value.font) && !installed.some((font) => font.name === value.font);
  // Название в списке написано самим шрифтом: выбирают глазами.
  const fontOptions: DropdownOption<string>[] = [
    ...GENERIC_FONTS.map((item, index) => ({
      value: item.id,
      label: item.label,
      style: { fontFamily: item.css },
      group: index === 0 ? t('editor.note.font.groupGeneric') : undefined,
    })),
    ...(missing ? [{ value: value.font, label: value.font }] : []),
    ...installed.map((font) => ({ value: font.name, label: font.name, style: { fontFamily: `'${font.name}'` } })),
  ].map((option, index) =>
    index === GENERIC_FONTS.length ? { ...option, group: t('editor.note.font.groupInstalled') } : option,
  );

  const toggle = (active: boolean, title: string, icon: ReactNode, onClick: () => void) => (
    <Tooltip label={title}>
      <button
        type="button"
        aria-label={title}
        aria-pressed={active}
        onPointerDown={hold}
        onClick={onClick}
        className={clsx(
          'flex h-7 w-7 items-center justify-center rounded transition-colors',
          active ? 'bg-accent-fill text-accent-fg' : 'text-secondary hover:bg-raised',
        )}
      >
        {icon}
      </button>
    </Tooltip>
  );

  const field =
    'h-7 rounded border border-line-input bg-sunken px-1 text-[11px] text-primary outline-none focus-visible:border-line-strong';

  return (
    <div
      onPointerDown={hold}
      // По метке поле ввода на листе узнаёт панель в ленте: щелчок по ней —
      // не «мимо рамки» (`NoteComposer`).
      data-text-style=""
      className={clsx(
        'flex items-center gap-1 whitespace-nowrap',
        floating
          ? 'rounded-lg border border-line-mid bg-base/95 px-1.5 py-1 shadow-2xl backdrop-blur'
          : 'px-1',
      )}
    >
      <Dropdown
        triggerRef={fontRef}
        value={value.font}
        onChange={(font) => onChange({ font })}
        options={fontOptions}
        ariaLabel={t('editor.note.font.aria')}
        title={t('editor.note.font.title')}
        className={clsx(field, 'flex w-[10.5rem] items-center gap-1 text-left')}
      />

      <SizeField value={value.size} onChange={(size) => onChange({ size })} className={field} />

      <span className="mx-0.5 h-5 w-px bg-raised" />

      {toggle(value.bold, t('editor.note.bold'), <Bold className="h-3.5 w-3.5" />, () =>
        onChange({ bold: !value.bold }),
      )}
      {toggle(value.italic, t('editor.note.italic'), <Italic className="h-3.5 w-3.5" />, () =>
        onChange({ italic: !value.italic }),
      )}

      {align && (
        <>
          <span className="mx-0.5 h-5 w-px bg-raised" />
          {toggle(
            value.align === 'left',
            t('editor.note.alignLeft'),
            <AlignLeft className="h-3.5 w-3.5" />,
            () => onChange({ align: 'left' }),
          )}
          {toggle(
            value.align === 'center',
            t('editor.note.alignCenter'),
            <AlignCenter className="h-3.5 w-3.5" />,
            () => onChange({ align: 'center' }),
          )}
          {toggle(
            value.align === 'right',
            t('editor.note.alignRight'),
            <AlignRight className="h-3.5 w-3.5" />,
            () => onChange({ align: 'right' }),
          )}
        </>
      )}

      {lineHeight && value.lineHeight !== undefined && (
        <>
          <span className="mx-0.5 h-5 w-px bg-raised" />
          <Tooltip label={t('editor.note.lineHeight')}>
            <div className="flex items-center gap-1">
              <StretchVertical className="h-3.5 w-3.5 text-muted" />
              <Dropdown
                value={String(value.lineHeight)}
                onChange={(lineHeight) => onChange({ lineHeight: Number(lineHeight) })}
                options={NOTE_LINE_HEIGHTS.map((option) => ({ value: String(option), label: String(option) }))}
                ariaLabel={t('editor.note.lineHeight')}
                className={clsx(field, 'flex w-14 items-center gap-1 text-left tabular-nums')}
              />
            </div>
          </Tooltip>
        </>
      )}

      <span className="mx-0.5 h-5 w-px bg-raised" />

      <ColorPick
        title={t('editor.note.textColor')}
        values={colors}
        current={value.color}
        custom
        onPick={(color) => onChange({ color })}
      />
      {background && value.background !== undefined && (
        <ColorPick
          title={t('editor.note.backgroundColor')}
          values={NOTE_BACKGROUNDS}
          current={value.background}
          onPick={(color) => onChange({ background: color })}
        />
      )}
    </div>
  );
}

/**
 * Кегль: список ступеней Word и свободный ввод — 10,5 или 13 пунктов.
 *
 * Значение принимается по Enter, по уходу из поля и по выбору из списка, а
 * не на каждое нажатие: иначе, набирая «14», человек на миг получал бы кегль
 * 1, и строка на листе прыгала бы.
 *
 * Ступени — список под стрелкой рядом с полем, а не `<datalist>` у поля. Тот
 * Chromium фильтрует по набранному: при «12» в поле список раскрывался с одной
 * строкой «12», и выбрать другой кегль было нельзя. Список свой (`Dropdown`):
 * тёмный, как всё приложение, и повторный выбор текущего кегля у него тоже
 * выбор — курсор возвращается в текст.
 */
function SizeField({
  value,
  onChange,
  className,
}: {
  value: number;
  onChange: (size: number) => void;
  className: string;
}) {
  const { t } = useLang();
  const [text, setText] = useState(String(value));
  useEffect(() => setText(String(value)), [value]);
  const commit = (raw: string) => {
    const parsed = Number(raw.replace(',', '.'));
    if (Number.isFinite(parsed) && parsed >= 1 && parsed <= 500) {
      onChange(Math.round(parsed * 2) / 2);
    } else {
      setText(String(value));
    }
  };
  return (
    <div className={clsx(className, 'flex items-center pr-0 focus-within:border-line-strong')}>
      <Tooltip label={t('editor.note.size')}>
        <input
          value={text}
          inputMode="decimal"
          aria-label={t('editor.note.size.aria')}
          onChange={(event) => setText(event.target.value)}
          onBlur={(event) => commit(event.target.value)}
          onKeyDown={(event) => {
            // IME: Enter во время набора подтверждает кандидата, а не
            // записывает кегль — иначе ввод обрывается на полуслове.
            if (event.key === 'Enter' && !isComposingEvent(event.nativeEvent)) {
              // Всплытие не гасим: по Enter в кегле поле ввода на листе
              // забирает курсор обратно.
              event.preventDefault();
              commit((event.target as HTMLInputElement).value);
            }
          }}
          className="h-full w-8 bg-transparent text-center tabular-nums outline-none"
        />
      </Tooltip>
      <Dropdown
        value={String(value)}
        onChange={commit}
        options={FONT_SIZES.map((size) => ({ value: String(size), label: String(size) }))}
        ariaLabel={t('editor.note.size.list')}
        title={t('editor.note.size.list')}
        className="flex h-full w-4 items-center justify-center text-secondary hover:text-primary"
      >
        <ChevronDown className="h-3.5 w-3.5" />
      </Dropdown>
    </div>
  );
}

/** Панель заметок разметки: та же, но над настройками в состоянии просмотра. */
export function NoteToolbar({
  floating = false,
  fontRef,
}: {
  floating?: boolean;
  fontRef?: RefObject<HTMLButtonElement | null>;
}) {
  const view = useView();
  const style = view.markupStyle;
  return (
    <TextStyleBar
      floating={floating}
      fontRef={fontRef}
      colors={NOTE_COLORS}
      value={{
        font: style.noteFont,
        size: style.noteSize,
        bold: style.noteBold,
        italic: style.noteItalic,
        color: style.noteText,
        align: style.noteAlign,
        lineHeight: style.noteLineHeight,
        background: style.noteBackground,
      }}
      onChange={(change) =>
        view.setMarkupStyle({
          ...(change.font !== undefined && { noteFont: change.font }),
          ...(change.size !== undefined && { noteSize: change.size }),
          ...(change.bold !== undefined && { noteBold: change.bold }),
          ...(change.italic !== undefined && { noteItalic: change.italic }),
          ...(change.color !== undefined && { noteText: change.color }),
          ...(change.align !== undefined && { noteAlign: change.align }),
          ...(change.lineHeight !== undefined && { noteLineHeight: change.lineHeight }),
          ...(change.background !== undefined && { noteBackground: change.background }),
        })
      }
    />
  );
}

/** Кружок цвета с выпадающей палитрой: в панели на неё нет места. */
function ColorPick({
  title,
  values,
  current,
  onPick,
  custom = false,
}: {
  title: string;
  values: readonly string[];
  current: string;
  onPick: (color: string) => void;
  /** Плюс «Другой цвет…» — любой, системным выбором. */
  custom?: boolean;
}) {
  const { t } = useLang();
  const [open, setOpen] = useState(false);

  return (
    <div className="relative">
      <Tooltip label={title}>
        <button
          type="button"
          aria-label={title}
          onPointerDown={hold}
          onClick={() => setOpen((value) => !value)}
          className="flex h-7 w-7 items-center justify-center rounded hover:bg-raised"
        >
          <span
            className="h-4 w-4 rounded-full border border-black/50"
            style={{ background: swatchBackground(current) }}
          />
        </button>
      </Tooltip>

      {open && (
        <div className="absolute left-0 top-8 z-20 flex items-center gap-1 rounded-lg border border-line-mid bg-base p-1.5 shadow-2xl">
          {values.map((color) => (
            <Tooltip
              key={color}
              label={isTransparent(color) ? t('editor.note.noBackground') : color}
              className="shrink-0"
            >
              <button
                type="button"
                aria-label={isTransparent(color) ? t('editor.note.noBackground') : color}
                onPointerDown={hold}
                onClick={() => {
                  onPick(color);
                  setOpen(false);
                }}
                className={clsx(
                  'h-5 w-5 rounded-full border transition-transform',
                  current.toLowerCase() === color.toLowerCase()
                    ? 'scale-110 border-white ring-1 ring-white/70'
                    : 'border-black/40 hover:scale-110',
                )}
                style={{ background: swatchBackground(color) }}
              />
            </Tooltip>
          ))}
          {custom && (
            <Tooltip label={t('editor.note.customColor')} className="shrink-0">
              <label
                className="relative ml-0.5 flex h-5 w-5 cursor-pointer items-center justify-center overflow-hidden rounded-full border border-line-strong"
                style={{ background: 'conic-gradient(red, yellow, lime, aqua, blue, magenta, red)' }}
              >
                <input
                  type="color"
                  value={/^#[0-9a-f]{6}$/i.test(current) ? current : '#000000'}
                  onChange={(event) => onPick(event.target.value)}
                  className="absolute inset-0 cursor-pointer opacity-0"
                />
              </label>
            </Tooltip>
          )}
        </div>
      )}
    </div>
  );
}
