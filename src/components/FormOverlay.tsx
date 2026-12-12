/**
 * Поля формы поверх листа.
 *
 * Ядро отдаёт рамку поля в координатах PDF: начало — левый нижний угол, y
 * растёт вверх. На экране всё наоборот: начало — левый верхний угол, y
 * растёт вниз, и лист может быть повёрнут. Пересчёт делается здесь, по тем
 * же правилам, что и у текстового слоя: собственные координаты страницы →
 * видимые.
 *
 * Считать «на глаз» нельзя: на повёрнутой странице поле уехало бы в угол,
 * а на странице с обрезанными полями — за её край. Отсюда и таблица
 * поворотов: она маленькая, но единственно верная.
 */

import type { CSSProperties, KeyboardEvent } from 'react';


import type { FormFieldDto } from '../api/types';
import { formValueOn, useForms } from '../app/forms';
import { useView } from '../app/view';

/** Рамка поля в координатах видимой страницы: пункты от левого верхнего угла. */
export interface DisplayRect {
  left: number;
  top: number;
  width: number;
  height: number;
}

/**
 * Рамка поля из координат PDF в координаты видимой страницы.
 *
 * `widthPt` и `heightPt` — размеры страницы **в том виде, в каком её
 * видно**: у страницы с поворотом на четверть ширина и высота меняются
 * местами. `rotation` — поворот страницы в градусах.
 */
export function formDisplayRect(
  rect: number[],
  widthPt: number,
  heightPt: number,
  rotation: number,
): DisplayRect {
  const [x0, y0, x1, y1] = rect;
  // Размеры рамки в собственных координатах поля.
  const ownWidth = Math.max(x1 - x0, 0);
  const ownHeight = Math.max(y1 - y0, 0);
  switch (((rotation % 360) + 360) % 360) {
    case 90:
      // Лист повёрнут на четверть: собственные координаты меняются местами,
      // и рамка тоже — иначе поле вытянуто не туда.
      return { left: y0, top: x0, width: ownHeight, height: ownWidth };
    case 180:
      return { left: widthPt - x1, top: y0, width: ownWidth, height: ownHeight };
    case 270:
      return { left: widthPt - y1, top: heightPt - x1, width: ownHeight, height: ownWidth };
    default:
      return { left: x0, top: heightPt - y1, width: ownWidth, height: ownHeight };
  }
}

/** Подсветка поля при фокусе: она должна быть видна, но не закрывать текст. */
const FOCUS_FILL = 'rgba(59, 130, 246, 0.12)';

export function FormOverlay({
  page,
  widthPt,
  heightPt,
  rotation,
  scale,
}: {
  /** Номер страницы, начиная с единицы. */
  page: number;
  widthPt: number;
  heightPt: number;
  rotation: number;
  /** Пикселей в пункте. */
  scale: number;
}) {
  const forms = useForms();
  const view = useView();
  const fields = forms.fields.filter((field) => field.pageIndex === page - 1);
  if (!view.formMode || fields.length === 0) return null;

  return (
    <div className="pointer-events-none absolute inset-0 z-20">
      {fields.map((field) => (
        <FieldControl
          key={field.id}
          field={field}
          widthPt={widthPt}
          heightPt={heightPt}
          rotation={rotation}
          scale={scale}
        />
      ))}
    </div>
  );
}

function FieldControl({
  field,
  widthPt,
  heightPt,
  rotation,
  scale,
}: {
  field: FormFieldDto;
  widthPt: number;
  heightPt: number;
  rotation: number;
  scale: number;
}) {
  const forms = useForms();
  const rect = formDisplayRect(field.rect, widthPt, heightPt, rotation);
  const value = forms.values[field.id] ?? '';

  // Кегль берём из файла; если его нет — по высоте рамки.
  const fontSize =
    field.fontSize > 0 ? field.fontSize * scale : Math.max(6, rect.height * scale * 0.62);

  const style: CSSProperties = {
    left: rect.left * scale,
    top: rect.top * scale,
    width: Math.max(rect.width * scale, 6),
    height: Math.max(rect.height * scale, 6),
  };

  /**
   * Переход по Tab: порядок полей задаёт ядро, а мы по нему и идём.
   * Своя обработка нужна из-за переключателей: в группе остановка одна, и
   * браузер по умолчанию прошёл бы по всем кнопкам подряд.
   */
  const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    // Ctrl+Z в поле отменяет набор, а не правку документа.
    const ctrl = event.ctrlKey || event.metaKey;
    if (ctrl && !event.altKey && (event.code === 'KeyZ' || event.code === 'KeyY')) {
      event.preventDefault();
      event.stopPropagation();
      if (event.code === 'KeyY' || event.shiftKey) forms.redoValue(field.id);
      else forms.undoValue(field.id);
      return;
    }
    if (event.key !== 'Tab') return;
    const next = forms.tabTarget(field.id, event.shiftKey);
    if (!next) return;
    event.preventDefault();
    forms.focusField(next);
  };

  const common = {
    style,
    onKeyDown,
    ref: (element: HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement | null) =>
      forms.register(field.id, element),
  };

  if (field.fieldType === 'checkbox') {
    return (
      <input
        {...common}
        type="checkbox"
        checked={formValueOn(value)}
        disabled={field.readOnly}
        onChange={(event) =>
          forms.setValue(field.id, event.target.checked ? field.exportValue : '')
        }
        className="pointer-events-auto absolute m-0 accent-accent-strong"
      />
    );
  }

  if (field.fieldType === 'radio') {
    // Группа — по имени поля: такие кнопки в файле принадлежат одному полю.
    const siblings = forms.fields.filter(
      (item) => item.fieldType === 'radio' && item.name === field.name,
    );
    return (
      <input
        {...common}
        type="radio"
        name={field.name}
        checked={formValueOn(value)}
        disabled={field.readOnly}
        onChange={() => {
          forms.setValue(field.id, field.exportValue);
          // Остальные кнопки группы гасим: браузер снимет отметку сам, а
          // состояние у нас своё.
          for (const sibling of siblings) {
            if (sibling.id !== field.id) forms.setValue(sibling.id, '');
          }
        }}
        className="pointer-events-auto absolute m-0 accent-accent-strong"
      />
    );
  }

  if (field.fieldType === 'choice') {
    const options = field.options.includes(value) || value === '' ? field.options : [value, ...field.options];
    return (
      <select
        {...common}
        value={value}
        disabled={field.readOnly}
        onChange={(event) => forms.setValue(field.id, event.target.value)}
        className="pointer-events-auto absolute rounded-[2px] border border-transparent bg-transparent text-[11px] text-black outline-none focus-visible:border-[rgba(59,130,246,0.45)]"
        style={{ ...style, fontSize: Math.max(8, fontSize) }}
      >
        {value !== '' && !field.options.includes(value) && <option value={value}>{value}</option>}
        {options.map((option) => (
          <option key={option} value={option}>
            {option}
          </option>
        ))}
      </select>
    );
  }

  if (field.multiline) {
    return (
      <textarea
        {...common}
        value={value}
        readOnly={field.readOnly}
        maxLength={field.maxLen ?? undefined}
        onChange={(event) => forms.setValue(field.id, event.target.value)}
        style={{ ...style, fontSize, color: '#000000' }}
        className="pointer-events-auto absolute resize-none rounded-[2px] border border-transparent bg-transparent px-1 leading-tight text-black outline-none focus-visible:border-[rgba(59,130,246,0.45)]"
        onFocus={(event) => {
          event.currentTarget.style.background = FOCUS_FILL;
        }}
        onBlur={(event) => {
          event.currentTarget.style.background = 'transparent';
        }}
      />
    );
  }

  return (
    <input
      {...common}
      type="text"
      value={value}
      readOnly={field.readOnly}
      maxLength={field.maxLen ?? undefined}
      onChange={(event) => forms.setValue(field.id, event.target.value)}
      style={{ ...style, fontSize, color: '#000000' }}
      className="pointer-events-auto absolute rounded-[2px] border border-transparent bg-transparent px-1 leading-tight text-black outline-none focus-visible:border-[rgba(59,130,246,0.45)]"
      onFocus={(event) => {
        event.currentTarget.style.background = FOCUS_FILL;
      }}
      onBlur={(event) => {
        event.currentTarget.style.background = 'transparent';
      }}
    />
  );
}
