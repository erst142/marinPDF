/**
 * Редактор PDF на листе: всё, что раньше делала панель справа, — теперь
 * мышью прямо на странице.
 *
 * Панели больше нет. Режим выбирают кнопкой ленты или меню «Правка» в
 * строке заголовка, а работа идёт здесь, по правилу «текст набирают на
 * странице, а не во всплывающем окне»:
 *
 * * **правка текста** — поверх абзацев лежат рамки: наведение показывает
 *   абзац целиком (с Alt — одну строку), щелчок открывает его редактором
 *   `TextFrameEditor` — перенос строк по ширине рамки, восемь ручек,
 *   выравнивание, сдвиг блоков ниже. Правая кнопка — меню блока: изменить,
 *   копировать, примечание, удалить;
 * * **новый текст** — протянутая рамка открывает тот же `TextFrameEditor`,
 *   только пустым: «Добавить текст» и «Редактировать текст» — один
 *   инструмент с одной панелью. «Машинка» остаётся полем `NoteComposer`;
 * * **картинки** — рамки вокруг картинок страницы. Выбранная получает ручки
 *   (`ImageTransform`): размер, поворот, перенос. Правая кнопка — заменить,
 *   извлечь в файл, повернуть, отразить, размер числами, свободная
 *   трансформация, удалить; Delete удаляет выбранную; рамка, протянутая по
 *   пустому месту, — вставить новую картинку туда;
 * * **пометка области** — рамка становится пометкой рецензирования и
 *   открывает поле комментария (`ReviewLayer`).
 *
 * Каждая правка идёт «на месте» (`store.editInPlace`): результат пишется во
 * временный файл, документ переоткрывается на него, отмена — историей
 * документа (Ctrl+Z).
 */

import clsx from 'clsx';
import {
  Copy,
  Download,
  FlipHorizontal2,
  FlipVertical2,
  ImagePlus,
  MessageSquarePlus,
  Pencil,
  Proportions,
  Replace,
  RotateCcw,
  RotateCw,
  ScanText,
  RulerDimensionLine,
  Scaling,
  Trash2,
} from 'lucide-react';
import { useCallback, useEffect, useMemo, useState } from 'react';

import * as api from '../api/client';
import type {
  ImageShape,
  InsertReport,
  PageImage,
  TextFrameEdit,
  TextFrameInfo,
  TextFrameReport,
  ViewRect,
} from '../api/types';
import { copyText } from '../app/desktop';
import { isListKey, isTypingTarget } from '../app/hotkeys';
import { useStore, type OpenDocument } from '../app/store';
import { DEFAULT_EDITOR_OPTIONS, isTransparent, noteFontName, useView, type EditorDraft, type MarkupStyle, type ViewValue } from '../app/view';
import { t as translate } from '../lang/core';
import { useLang } from '../lang/react';
import { ContextMenu, type MenuAction, type MenuPosition } from './ContextMenu';
import { ImageSizeCard, TransformFrame } from './ImageTransform';
import { NoteComposer, noteLook, type ComposerLook, type SheetBox } from './NoteComposer';
import type { TextStyle } from './NoteToolbar';
import { TextFrameEditor } from './TextFrameEditor';
import { formatBytes } from './ui';

// ---------------------------------------------------------------------------
// Оформление строки
// ---------------------------------------------------------------------------

/**
 * Как выглядит блок текста на листе — ровно так, как он ляжет в файл.
 *
 * Отступ внутри рамки зависит от подложки: с подложкой текст от неё
 * отступает (`кегль * 0.35` — так же, как в ядре), без подложки ложится
 * впритык. Расхождение с ядром было бы видно: на экране текст стоял бы по
 * одному краю, а в файле — по другому.
 */
function blockLook(style: MarkupStyle): ComposerLook {
  const look = noteLook(style);
  if (isTransparent(style.noteBackground)) look.padding = 0;
  return look;
}

/** Оформление новой рамки: то же, что у заметки, — панель набора одна на всё. */
function frameStyle(style: MarkupStyle): TextStyle {
  return {
    font: style.noteFont,
    size: style.noteSize,
    bold: style.noteBold,
    italic: style.noteItalic,
    color: style.noteText,
  };
}

/** Угол в пределах (−180; 180]. */
const turn = (degrees: number) => {
  const wrapped = ((degrees % 360) + 360) % 360;
  return wrapped > 180 ? wrapped - 360 : wrapped;
};

/** Расширение файла для картинки: JPEG и JPEG 2000 — как лежат, прочее — PNG. */
function extensionOf(image: PageImage): string {
  if (image.filters.length === 1 && image.filters[0] === 'DCTDecode') return 'jpg';
  if (image.filters.length === 1 && image.filters[0] === 'JPXDecode') return 'jp2';
  return 'png';
}

/**
 * Начать вставку картинки посреди страницы — для кнопки ленты и меню.
 *
 * Рамка — середина листа, половина его ширины: картинка впишется в неё со
 * своими пропорциями. Режим «Картинки» включается, а новая картинка сразу
 * выбирается: рамка с ручками — размер и поворот, правая кнопка — заменить,
 * извлечь, удалить.
 */
export function insertImageOnPage(view: ViewValue, doc: OpenDocument) {
  const geometry = doc.info?.pages[view.page - 1];
  const width = geometry?.widthPt ?? 595;
  const height = geometry?.heightPt ?? 842;
  const rect = { left: width * 0.25, top: height * 0.25, width: width * 0.5, height: height * 0.5 };
  view.setEditorOnPage({
    action: 'image',
    draft: { page: view.page, rect },
    options: view.editorOnPage?.options ?? DEFAULT_EDITOR_OPTIONS,
  });
  view.setTool('edit');
}

/** Какое место картинки ближе всех к рамке `rect`: там она и встала. */
function nearestPlacement(image: PageImage, rect: ViewRect): number {
  let best = image.placements.length - 1;
  let distance = Number.POSITIVE_INFINITY;
  image.placements.forEach((place, index) => {
    const d =
      Math.abs(place.left - rect.left) +
      Math.abs(place.top - rect.top) +
      Math.abs(place.width - rect.width) +
      Math.abs(place.height - rect.height);
    if (d < distance) {
      distance = d;
      best = index;
    }
  });
  return best;
}

/**
 * Все картинки страницы — в выбранную папку, каждая в своём формате: JPEG
 * как лежит в документе, остальное — PNG.
 */
export async function extractPageImages(
  doc: OpenDocument,
  page: number,
  notify: (notice: { kind: 'success' | 'error' | 'info'; title: string; detail?: string; outputs?: string[] }) => unknown,
) {
  const source = { path: doc.path, pages: null, password: doc.password ?? null };
  const list = await api.editorListImages(source, page).catch(() => [] as PageImage[]);
  if (list.length === 0) {
    notify({
      kind: 'error',
      title: translate('editor.image.none.title', { page }),
      detail: translate('editor.image.none.detail'),
    });
    return;
  }
  const dir = await api.pickDirectory(translate('editor.image.pickFolder'));
  if (!dir) return;
  const outputs: string[] = [];
  for (const image of list) {
    const output = `${dir}\\${translate('editor.image.fileName', { page })}-${image.name}.${extensionOf(image)}`;
    try {
      const report = await api.editorExtractImage(source, { page, name: image.name, output });
      outputs.push(...report.outcome.outputs);
    } catch {
      // Одна несохранённая картинка не повод бросать остальные.
    }
  }
  notify({
    kind: outputs.length ? 'success' : 'error',
    title: translate('editor.image.saved.title', { saved: outputs.length, total: list.length }),
    outputs,
  });
}

// ---------------------------------------------------------------------------
// Слой
// ---------------------------------------------------------------------------

export function EditorLayer({
  doc,
  boxes,
  scale,
}: {
  doc: OpenDocument;
  boxes: SheetBox[];
  scale: number;
}) {
  const { t } = useLang();
  const { editInPlace, notify } = useStore();
  const view = useView();
  const editor = view.editorOnPage;
  const action = editor?.action ?? null;
  const draft = editor?.draft ?? null;
  const [menu, setMenu] = useState<{ position: MenuPosition; actions: (MenuAction | 'separator')[] } | null>(null);

  const setDraft = useCallback(
    (next: EditorDraft | null) => {
      if (view.editorOnPage) view.setEditorOnPage({ ...view.editorOnPage, draft: next });
    },
    [view],
  );

  const page = view.page;
  // В зависимостях — только примитивы: объект документа меняется на каждое
  // обновление стора, и эффект отменял бы собственный запрос (см. «Грабли»).
  const path = doc.path;
  const password = doc.password ?? null;
  const source = useCallback(() => ({ path, pages: null, password }), [path, password]);

  // --- Рамки текста --------------------------------------------------------

  const [frames, setFrames] = useState<{ page: number; path: string; list: TextFrameInfo[] } | null>(null);
  /** Открытая рамка: `null` — ни одна не открыта. */
  const [active, setActive] = useState<{
    id: string;
    mode: 'border' | 'text';
    caret: { x: number; y: number } | null;
  } | null>(null);
  /**
   * Распознанный текст блока: с ним открывают редактор. `null` — рамка
   * открывается своим текстом.
   */
  const [seed, setSeed] = useState<{ id: string; text: string } | null>(null);
  /** Рамка, которую сейчас распознают: второй раз по ней не кликнуть. */
  const [recognizing, setRecognizing] = useState<string | null>(null);
  // Alt держит режим «Строка» временно: пока он зажат, подсвечиваются и
  // открываются отдельные строки, а не абзацы.
  const [alt, setAlt] = useState(false);

  useEffect(() => {
    if (action !== 'replace' && action !== 'block') return;
    let cancelled = false;
    setActive(null);
    api
      .editorListFrames({ path, pages: null, password }, page)
      .then((answer) => {
        if (!cancelled) setFrames({ page, path, list: answer.frames });
      })
      .catch((error) => {
        if (cancelled) return;
        setFrames({ page, path, list: [] });
        notify({
          kind: 'error',
          title: t('editor.text.pageUnread.title'),
          detail: error instanceof api.CoreFailure ? error.message : String(error),
        });
      });
    return () => {
      cancelled = true;
    };
  }, [action, path, password, page, notify, t]);

  useEffect(() => {
    if (action !== 'replace') return;
    const down = (event: KeyboardEvent) => {
      if (event.key === 'Alt') setAlt(true);
    };
    const up = (event: KeyboardEvent) => {
      if (event.key === 'Alt') setAlt(false);
    };
    // Alt+Tab уводит фокус, и отпускание клавиши до окна не доходит.
    const blur = () => setAlt(false);
    window.addEventListener('keydown', down);
    window.addEventListener('keyup', up);
    window.addEventListener('blur', blur);
    return () => {
      window.removeEventListener('keydown', down);
      window.removeEventListener('keyup', up);
      window.removeEventListener('blur', blur);
      setAlt(false);
    };
  }, [action]);

  /** Что сейчас выделяется: абзац или одна строка. */
  const selectionMode: 'paragraph' | 'line' =
    alt || editor?.options.selection === 'line' ? 'line' : 'paragraph';

  // Рамки именно этого файла и этой страницы: после правки документ
  // переоткрывается на временный файл, а старый список ещё на миг в кадре.
  const pageFrames = frames && frames.path === path && frames.page === page ? frames : null;

  // Повёрнутая строка — сама себе рамка: в абзац её не склеить, поэтому она
  // видна в обоих режимах.
  const visible = useMemo(
    () =>
      (pageFrames?.list ?? []).filter((frame) =>
        selectionMode === 'line' ? frame.kind === 'single-line' : frame.kind !== 'single-line' || frame.angle !== 0,
      ),
    [pageFrames, selectionMode],
  );

  // К краям и центрам соседних абзацев прилипает рамка при перетаскивании.
  const neighbors = useMemo(
    () => (pageFrames?.list ?? []).filter((frame) => frame.kind !== 'single-line'),
    [pageFrames],
  );

  const activeFrame = useMemo(
    () => (active ? (pageFrames?.list.find((frame) => frame.id === active.id) ?? null) : null),
    [active, pageFrames],
  );

  /** Оформление новой рамки — то же, что у заметки. */
  const initialStyle = useMemo(() => frameStyle(view.markupStyle), [view.markupStyle]);

  /** Размер листа в пунктах: без него направляющим не дотянуть до краёв. */
  const sizeOf = (number: number) => {
    const geometry = doc.info?.pages[number - 1];
    return { width: geometry?.widthPt ?? 595, height: geometry?.heightPt ?? 842 };
  };

  /** Щелчок по рамке: граница выделяет контейнер, середина — сразу набор. */
  const openFrame = (event: React.PointerEvent<HTMLElement>, frame: TextFrameInfo) => {
    // Нажатие гасим здесь: иначе просмотрщик начал бы на нём выделение.
    event.preventDefault();
    event.stopPropagation();
    if (event.button !== 0) return;
    if (!frame.editable) {
      // Шрифт рамки не прочесть: в файле нет ни его имени, ни таблицы букв,
      // и замена стёрла бы текст. Говорим, что случилось и что делать дальше;
      // остальные блоки страницы правятся как обычно.
      notify({
        id: 'frame-not-editable',
        kind: 'error',
        title: t('editor.text.notEditable.title'),
        detail: frame.fontFamily
          ? t('editor.text.notEditable.withFont', { font: frame.fontFamily })
          : t('editor.text.notEditable.noFont'),
      });
      return;
    }
    const rect = event.currentTarget.getBoundingClientRect();
    const edge = Math.min(
      event.clientX - rect.left,
      rect.right - event.clientX,
      event.clientY - rect.top,
      rect.bottom - event.clientY,
    );
    const border = edge <= 4;
    setSeed(null);
    setActive({
      id: frame.id,
      mode: border ? 'border' : 'text',
      caret: border
        ? null
        : {
            x: frame.bbox.left + (event.clientX - rect.left) / scale,
            y: frame.bbox.top + (event.clientY - rect.top) / scale,
          },
    });
  };

  /** Записывает правку рамки «на месте»: документ переоткроется на результате. */
  const commitFrame = async (edit: TextFrameEdit, title: string) => {
    setActive(null);
    setDraft(null);
    let report: TextFrameReport | null = null;
    await editInPlace(
      doc,
      title,
      async (src, output) => {
        report = await api.editorCommitTextFrame(src, edit, output);
      },
      // Правка рамки меняет только свою страницу: остальные листы не
      // перерисовываются, а их картинки приходят из кэша ядра сразу.
      { pages: [edit.page] },
    );
    const done = report as TextFrameReport | null;
    if (done?.overflow) {
      notify({
        kind: 'error',
        title: t('editor.text.overflow.title'),
        detail: t('editor.text.overflow.detail'),
      });
    }
    // Подмена шрифта видна сразу: иначе человек правит текст и не знает,
    // что часть абзаца набрана чужим шрифтом и лежит чуть иначе.
    if (done?.fontUnreadable) {
      // Шрифт блока не читается: весь текст набран системным шрифтом. Это не
      // «часть текста», поэтому и сообщение другое.
      notify({
        kind: 'warning',
        title: t('editor.text.blockFontUnreadable.title'),
        detail: t('editor.text.blockFontUnreadable.detail'),
      });
    } else if (done && done.replacedSpans > 0) {
      const letters = done.missingGlyphs.join(' ');
      notify({
        kind: 'warning',
        title: t('editor.text.fontSwapped.title'),
        detail: letters
          ? t('editor.text.fontSwapped.detail', { letters })
          : t('editor.text.fontSwapped.detailNoLetters'),
      });
    }
  };

  /**
   * Распознаёт текст блока по картинке страницы: шрифт блока прочесть нельзя,
   * а нарисованные буквы читаются всегда.
   */
  const recognizeFrame = async (frame: TextFrameInfo) => {
    const number = pageFrames?.page ?? page;
    setRecognizing(frame.id);
    try {
      const found = await api.editorRecognizeFrameText(source(), number, frame.bbox);
      if (!found.text.trim()) {
        notify({
          kind: 'error',
          title: t('editor.text.recognize.empty.title'),
          detail: t('editor.text.recognize.empty.detail'),
        });
        return;
      }
      setSeed({ id: frame.id, text: found.text });
      setActive({ id: frame.id, mode: 'text', caret: null });
      notify({
        kind: 'success',
        title: t('editor.text.recognize.done.title'),
        detail: t('editor.text.recognize.done.detail', { words: found.words }),
      });
    } catch (error) {
      notify({
        kind: 'error',
        title: t('editor.text.recognize.failed.title'),
        detail: error instanceof api.CoreFailure ? error.message : String(error),
      });
    } finally {
      setRecognizing(null);
    }
  };

  const frameMenu = (event: React.MouseEvent, frame: TextFrameInfo) => {
    event.preventDefault();
    event.stopPropagation();
    const number = pageFrames?.page ?? page;
    // Блок с непрочитанным шрифтом правят иначе: его переписывают или
    // распознают по картинке страницы.
    const main: MenuAction[] = frame.editable
      ? [
          {
            id: 'edit',
            label: t('editor.text.edit'),
            icon: Pencil,
            hint: t('editor.text.menu.click'),
            onSelect: () => {
              setSeed(null);
              setActive({ id: frame.id, mode: 'text', caret: null });
            },
          },
        ]
      : [
          {
            id: 'recognize',
            label: t('editor.text.menu.recognize'),
            icon: ScanText,
            hint: t('editor.text.menu.recognizeHint'),
            disabled: recognizing === frame.id,
            onSelect: () => void recognizeFrame(frame),
          },
          {
            id: 'rewrite',
            label: t('editor.text.menu.rewrite'),
            icon: Pencil,
            onSelect: () => {
              setSeed(null);
              setActive({ id: frame.id, mode: 'text', caret: null });
            },
          },
        ];
    setMenu({
      position: { x: event.clientX, y: event.clientY },
      actions: [
        ...main,
        {
          id: 'copy',
          label: t('editor.text.menu.copy'),
          icon: Copy,
          onSelect: () => copyText(frame.text, notify),
        },
        {
          id: 'comment',
          label: t('editor.text.menu.comment'),
          icon: MessageSquarePlus,
          hint: 'Ctrl+Alt+M',
          onSelect: () => view.setReviewDraft({ page: number, kind: 'text', rects: [frame.bbox], quote: frame.text }),
        },
        'separator',
        {
          id: 'delete',
          label: t('editor.text.menu.delete'),
          icon: Trash2,
          danger: true,
          disabled: !frame.editable,
          onSelect: () =>
            void commitFrame(
              {
                page: number,
                frame: frame.id,
                spans: [],
                // Высота 0,01 pt — не ноль (ядро отвергает рамку без высоты),
                // а блоки ниже поднимаются на всю прежнюю высоту.
                bbox: { ...frame.bbox, height: 0.01 },
                alignment: frame.alignment,
                fontSize: frame.fontSize,
                color: frame.color,
                lineHeight: frame.lineHeight,
                firstBaseline: frame.firstBaseline,
                shiftFollowing: frame.kind === 'paragraph',
              },
              t('editor.text.delete.title'),
            ),
        },
      ],
    });
  };

  // --- Картинки ---------------------------------------------------------------

  const [images, setImages] = useState<{ page: number; path: string; list: PageImage[] } | null>(null);
  const [chosen, setChosen] = useState<{ name: string; placement: number } | null>(null);
  // Картинка, которую только что вставили: её надо сразу выбрать.
  const [fresh, setFresh] = useState<{ name: string; rect: ViewRect } | null>(null);
  // Свободная трансформация: угловые ручки не держат пропорции.
  const [free, setFree] = useState(false);
  const [sizeCard, setSizeCard] = useState<{ position: MenuPosition; image: PageImage; placement: number } | null>(null);

  useEffect(() => {
    if (action !== 'image') return;
    let cancelled = false;
    api
      .editorListImages({ path, pages: null, password }, page)
      .then((list) => {
        if (cancelled) return;
        setImages({ page, path, list });
        // Выбор переживает правку: повёрнутую картинку удобно тут же
        // поправить ещё раз. Пропала картинка или место — выбор снимается.
        setChosen((current) =>
          current && list.some((item) => item.name === current.name && item.shapes.length > current.placement)
            ? current
            : null,
        );
      })
      .catch(() => {
        if (!cancelled) setImages({ page, path, list: [] });
      });
    return () => {
      cancelled = true;
    };
  }, [action, path, password, page]);

  // Только что вставленная картинка выбирается сама — с рамкой и ручками:
  // человек вставил её, чтобы подвинуть или уменьшить, а без выбора её не
  // было видно вовсе. Ждём список именно того файла, в который она записана:
  // до перезагрузки документа её в списке ещё нет.
  useEffect(() => {
    if (!fresh || !images || images.path !== path) return;
    const image = images.list.find((item) => item.name === fresh.name);
    setFresh(null);
    if (!image) return;
    setChosen({ name: image.name, placement: nearestPlacement(image, fresh.rect) });
  }, [fresh, images, path]);

  const replaceImage = async (image: PageImage, scope: 'page' | 'document' = 'page') => {
    const picked = await api.pickFiles([api.IMAGE_FILTER], false);
    const file = picked[0];
    if (!file) return;
    let report: Awaited<ReturnType<typeof api.editorReplaceImage>> | null = null;
    await editInPlace(
      doc,
      t('editor.image.replace.title'),
      async (src, output) => {
        report = await api.editorReplaceImage(
          src,
          { page: images?.page ?? page, name: image.name, imagePath: file, fit: 'contain', scope },
          output,
        );
      },
      // Замена на одной странице трогает только её; «везде» — любую.
      scope === 'page' ? { pages: [images?.page ?? page] } : undefined,
    );
    const done = report as Awaited<ReturnType<typeof api.editorReplaceImage>> | null;
    if (done && done.untouchedPages > 0) {
      notify({
        kind: 'warning',
        title: t('editor.image.replaced.title'),
        detail: t('editor.image.replaced.detail', { count: done.untouchedPages }),
      });
    }
  };

  const extractImage = async (image: PageImage) => {
    const extension = extensionOf(image);
    const suggested = await api.suggestOutput(
      doc.originalPath,
      `${t('editor.image.fileName', { page: images?.page ?? page })}-${image.name}`,
      extension,
    );
    const output = await api.pickSavePath(suggested, [
      {
        nameKey:
          extension === 'jpg'
            ? 'file.jpeg'
            : extension === 'jp2'
              ? 'file.jpeg2000'
              : 'file.png',
        extensions: [extension],
      },
      { nameKey: 'file.png', extensions: ['png'] },
    ]);
    if (!output) return;
    try {
      const report = await api.editorExtractImage(source(), { page: images?.page ?? page, name: image.name, output });
      notify({
        kind: 'success',
        title: t('editor.image.extracted.title'),
        detail: `${report.width} × ${report.height}${report.verbatim ? t('editor.image.extracted.verbatim') : ''}`,
        outputs: report.outcome.outputs,
      });
    } catch (error) {
      notify({
        kind: 'error',
        title: t('editor.image.extractFailed.title'),
        detail: error instanceof Error ? error.message : String(error),
      });
    }
  };

  const extractAll = () => extractPageImages(doc, images?.page ?? page, notify);

  /** Ставит место картинки так, как задано: размер, поворот, отражение. */
  const transformImage = async (image: PageImage, placement: number, shape: ImageShape) => {
    await editInPlace(
      doc,
      t('editor.image.transform.title'),
      (src, output) =>
        api.editorTransformImage(src, { page: images?.page ?? page, name: image.name, placement, shape }, output),
      { pages: [images?.page ?? page] },
    );
  };

  const removeImage = async (image: PageImage, placement: number | null) => {
    setChosen(null);
    let report: Awaited<ReturnType<typeof api.editorRemoveImage>> | null = null;
    await editInPlace(
      doc,
      t('editor.image.remove.title'),
      async (src, output) => {
        report = await api.editorRemoveImage(src, { page: images?.page ?? page, name: image.name, placement }, output);
      },
      { pages: [images?.page ?? page] },
    );
    const done = report as Awaited<ReturnType<typeof api.editorRemoveImage>> | null;
    if (done && !done.dropped) {
      notify({
        kind: 'error',
        title: t('editor.image.removed.title'),
        detail: t('editor.image.removed.detail'),
      });
    }
  };

  const imageMenu = (event: React.MouseEvent, image: PageImage, placement: number) => {
    event.preventDefault();
    event.stopPropagation();
    setChosen({ name: image.name, placement });
    // Внутри формы место картинки не разобрать — трансформировать нечего.
    const shape = image.shapes[placement] ?? null;
    setMenu({
      position: { x: event.clientX, y: event.clientY },
      actions: [
        { id: 'replace', label: t('editor.image.menu.replace'), icon: Replace, hint: t('editor.image.menu.replaceHint'), onSelect: () => void replaceImage(image) },
        ...(image.pagesUsing > 1
          ? [
              {
                id: 'replace-all',
                label: t('editor.image.menu.replaceAll', { count: image.pagesUsing }),
                icon: Replace,
                onSelect: () => void replaceImage(image, 'document'),
              },
            ]
          : []),
        { id: 'extract', label: t('editor.image.menu.extract'), icon: Download, onSelect: () => void extractImage(image) },
        ...(shape
          ? [
              'separator' as const,
              {
                id: 'rotate-cw',
                label: t('editor.image.menu.rotateCw'),
                icon: RotateCw,
                onSelect: () => void transformImage(image, placement, { ...shape, rotation: turn(shape.rotation + 90) }),
              },
              {
                id: 'rotate-ccw',
                label: t('editor.image.menu.rotateCcw'),
                icon: RotateCcw,
                onSelect: () => void transformImage(image, placement, { ...shape, rotation: turn(shape.rotation - 90) }),
              },
              {
                id: 'flip-h',
                label: t('editor.image.menu.flipH'),
                icon: FlipHorizontal2,
                onSelect: () => void transformImage(image, placement, { ...shape, flipped: !shape.flipped }),
              },
              {
                id: 'flip-v',
                label: t('editor.image.menu.flipV'),
                icon: FlipVertical2,
                onSelect: () =>
                  void transformImage(image, placement, { ...shape, flipped: !shape.flipped, rotation: turn(shape.rotation + 180) }),
              },
              {
                id: 'size',
                label: t('editor.image.menu.size'),
                icon: RulerDimensionLine,
                onSelect: () => setSizeCard({ position: { x: event.clientX, y: event.clientY }, image, placement }),
              },
              {
                id: 'natural',
                label: t('editor.image.menu.natural'),
                icon: Proportions,
                onSelect: () =>
                  void transformImage(image, placement, {
                    ...shape,
                    height: shape.width * (image.height / Math.max(image.width, 1)),
                  }),
              },
              {
                id: 'reset-turn',
                label: t('editor.image.menu.reset'),
                icon: RotateCcw,
                disabled: Math.abs(shape.rotation) < 0.05 && !shape.flipped,
                onSelect: () => void transformImage(image, placement, { ...shape, rotation: 0, flipped: false }),
              },
              {
                id: 'free',
                label: t('editor.image.menu.free'),
                icon: Scaling,
                checked: free,
                hint: free ? t('editor.image.menu.freeOn') : 'Shift',
                onSelect: () => setFree((value) => !value),
              },
            ]
          : []),
        {
          id: 'extract-all',
          label: t('editor.image.menu.extractAll'),
          icon: Download,
          disabled: (images?.list.length ?? 0) < 2,
          onSelect: () => void extractAll(),
        },
        {
          id: 'comment',
          label: t('editor.image.menu.comment'),
          icon: MessageSquarePlus,
          onSelect: () =>
            view.setReviewDraft({ page: images?.page ?? page, kind: 'area', rects: [image.placements[placement]] }),
        },
        'separator',
        {
          id: 'info',
          label: `${image.width} × ${image.height} · ${[image.colorSpace, formatBytes(image.encodedBytes)].filter(Boolean).join(' · ')}`,
          disabled: true,
          onSelect: () => undefined,
        },
        'separator',
        {
          id: 'delete',
          label: t('editor.image.menu.delete'),
          icon: Trash2,
          hint: 'Delete',
          danger: true,
          onSelect: () => void removeImage(image, image.placements.length > 1 ? placement : null),
        },
      ],
    });
  };

  // Delete — удалить выбранную картинку, Esc — снять выбор. Как в Word.
  useEffect(() => {
    if (action !== 'image' || !chosen) return;
    const onKey = (event: KeyboardEvent) => {
      if (isTypingTarget(event.target) || isListKey(event)) return;
      if (event.key === 'Escape') {
        setChosen(null);
        return;
      }
      if (event.key !== 'Delete' && event.key !== 'Backspace') return;
      const image = images?.list.find((item) => item.name === chosen.name);
      if (!image) return;
      event.preventDefault();
      void removeImage(image, image.placements.length > 1 ? chosen.placement : null);
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [action, chosen, images]);

  // --- Протянутая рамка ---------------------------------------------------------

  // Картинке и пометке поле ввода не нужно: рамку забирают сразу.
  useEffect(() => {
    if (!editor || !draft) return;
    if (editor.action === 'review') {
      setDraft(null);
      view.setReviewDraft({ page: draft.page, kind: 'area', rects: [draft.rect] });
      return;
    }
    if (editor.action !== 'image') return;
    const target = draft;
    setDraft(null);
    void (async () => {
      const picked = await api.pickFiles([api.IMAGE_FILTER], false);
      const file = picked[0];
      if (!file) return;
      let report: InsertReport | null = null;
      await editInPlace(
        doc,
        t('editor.image.insert.title'),
        async (src, output) => {
          report = await api.editorInsertImage(
            src,
            { page: target.page, rect: target.rect as ViewRect, imagePath: file, keepAspect: true },
            output,
          );
        },
        { pages: [target.page] },
      );
      const done = report as InsertReport | null;
      if (!done) return;
      // Новая картинка сразу выбрана: рамка с ручками — размер и поворот,
      // правая кнопка — заменить, извлечь, удалить.
      setFresh({ name: done.name, rect: done.rect });
      notify({
        id: 'image-inserted',
        kind: 'success',
        title: t('editor.image.inserted.title'),
        detail: t('editor.image.inserted.detail'),
      });
    })();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [editor, draft]);

  // --- Блок текста --------------------------------------------------------------

  const commitBlock = async (target: EditorDraft, text: string, height: number) => {
    setDraft(null);
    if (!editor || !text.trim()) return;
    const style = view.markupStyle;
    let report: Awaited<ReturnType<typeof api.editorInsertText>> | null = null;
    await editInPlace(doc, t('editor.text.block.title'), async (src, output) => {
      report = await api.editorInsertText(
        src,
        {
          page: target.page,
          rect: { ...target.rect, height },
          text,
          fontFamily: noteFontName(style),
          fontSize: style.noteSize,
          lineSpacing: style.noteLineHeight,
          align: style.noteAlign,
          color: style.noteText,
          overflow: editor.options.overflow,
          // Подложка блока: та же, что у заметки. Без неё блок остаётся
          // голым текстом, а «наклейка» — половина смысла блока.
          background: style.noteBackground,
          // «Машинка» не переносит: строки — только по Enter, рамку
          // ядро расширит до самой длинной.
          wrap: editor.options.blockStyle !== 'typewriter',
        },
        output,
      );
    });
    const done = report as Awaited<ReturnType<typeof api.editorInsertText>> | null;
    if (done?.addedPages) {
      notify({
        kind: 'error',
        title: t('editor.text.block.overflow.title'),
        detail: t('editor.text.block.overflow.pages', { count: done.addedPages }),
      });
    }
    if (done?.remainder) {
      notify({
        kind: 'error',
        title: t('editor.text.block.overflow.title'),
        detail: t('editor.text.block.overflow.remainder', {
          text: `${done.remainder.slice(0, 120)}${done.remainder.length > 120 ? '…' : ''}`,
        }),
      });
    }
  };

  // --- Отрисовка --------------------------------------------------------------

  const draftBox = draft ? (boxes.find((box) => box.number === draft.page) ?? null) : null;
  const frameBox = pageFrames ? (boxes.find((box) => box.number === pageFrames.page) ?? null) : null;
  const imageBox = images ? (boxes.find((box) => box.number === images.page) ?? null) : null;

  return (
    <>
      {action === 'replace' && pageFrames && frameBox && !activeFrame && (
        <div className="pointer-events-none absolute inset-0 z-30">
          {visible.map((frame) => (
            <button
              key={frame.id}
              type="button"
              title={
                frame.editable
                  ? t('editor.text.frame.tooltip', {
                      font: frame.fontFamily || t('editor.text.frame.unnamedFont'),
                      size: Math.round(frame.fontSize * 10) / 10,
                    })
                  : frame.fontFamily
                    ? t('editor.text.frame.fontUnreadable', { font: frame.fontFamily })
                    : t('editor.text.frame.fontUnreadableNoName')
              }
              onPointerDown={(event) => openFrame(event, frame)}
              onContextMenu={(event) => frameMenu(event, frame)}
              className={
                frame.editable
                  ? 'pointer-events-auto absolute rounded-[1px] outline-dashed outline-1 outline-transparent hover:bg-accent/10 hover:outline-accent'
                  : 'pointer-events-auto absolute cursor-not-allowed rounded-[1px] outline-dashed outline-1 outline-danger/50'
              }
              style={{
                left: frameBox.left + frame.bbox.left * scale,
                top: frameBox.top + frame.bbox.top * scale,
                width: Math.max(frame.bbox.width * scale, 2),
                height: Math.max(frame.bbox.height * scale, 2),
              }}
            />
          ))}
        </div>
      )}

      {action === 'replace' && active && activeFrame && frameBox && (
        <TextFrameEditor
          key={activeFrame.id}
          box={frameBox}
          scale={scale}
          page={pageFrames?.page ?? page}
          frame={activeFrame}
          rect={activeFrame.bbox}
          initialText={seed?.id === activeFrame.id ? seed.text : undefined}
          startMode={active.mode}
          caretAt={active.caret}
          neighbors={neighbors}
          pageSize={sizeOf(pageFrames?.page ?? page)}
          initialStyle={initialStyle}
          onCommit={(edit) => void commitFrame(edit, edit.spans.length ? t('editor.text.edit.title') : t('editor.text.delete.title'))}
          onCancel={() => setActive(null)}
        />
      )}

      {action === 'image' && images && imageBox && (
        <div className="pointer-events-none absolute inset-0 z-30">
          {images.list.flatMap((image) =>
            image.placements.map((rect, placement) => {
              const selected = chosen?.name === image.name && chosen.placement === placement;
              return (
                <button
                  key={`${image.name}-${placement}`}
                  type="button"
                  title={t('editor.image.tooltip', {
                    name: image.name,
                    width: image.width,
                    height: image.height,
                  })}
                  onPointerDown={(event) => event.stopPropagation()}
                  onClick={() => setChosen({ name: image.name, placement })}
                  onDoubleClick={() => void replaceImage(image)}
                  onContextMenu={(event) => imageMenu(event, image, placement)}
                  className={clsx(
                    'pointer-events-auto absolute rounded-[2px] outline transition-colors',
                    selected
                      ? 'bg-success/15 outline-2 outline-success'
                      : 'outline-1 outline-dashed outline-success/70 hover:bg-success/10 hover:outline-success',
                  )}
                  style={{
                    left: imageBox.left + rect.left * scale,
                    top: imageBox.top + rect.top * scale,
                    width: Math.max(rect.width * scale, 6),
                    height: Math.max(rect.height * scale, 6),
                  }}
                >
                  {selected && (
                    <span className="absolute -top-5 left-0 flex items-center gap-1 whitespace-nowrap rounded bg-success px-1 text-[10px] text-success-on">
                      <ImagePlus className="h-3.5 w-3.5" /> {t('editor.image.selected', { name: image.name })}
                    </span>
                  )}
                </button>
              );
            }),
          )}
        </div>
      )}

      {action === 'image' &&
        images &&
        imageBox &&
        chosen &&
        (() => {
          const image = images.list.find((item) => item.name === chosen.name);
          const shape = image?.shapes[chosen.placement];
          if (!image || !shape) return null;
          return (
            <TransformFrame
              key={`${image.name}-${chosen.placement}-${path}`}
              box={imageBox}
              scale={scale}
              shape={shape}
              free={free}
              onCommit={(next) => void transformImage(image, chosen.placement, next)}
              onMenu={(event) => imageMenu(event, image, chosen.placement)}
              onDoubleClick={() => void replaceImage(image)}
            />
          );
        })()}

      {sizeCard && sizeCard.image.shapes[sizeCard.placement] && (
        <ImageSizeCard
          position={sizeCard.position}
          shape={sizeCard.image.shapes[sizeCard.placement]}
          pixels={{ width: sizeCard.image.width, height: sizeCard.image.height }}
          onApply={(shape) => void transformImage(sizeCard.image, sizeCard.placement, shape)}
          onClose={() => setSizeCard(null)}
        />
      )}

      {action === 'block' &&
        draft &&
        draftBox &&
        (editor?.options.blockStyle === 'typewriter' ? (
          <NoteComposer
            key={`block-${draft.page}-${draft.rect.left}-${draft.rect.top}`}
            draft={draft}
            box={draftBox}
            scale={scale}
            // Подложка — та же, что у заметки: без неё поле обещало бы то, чего
            // в файле не будет.
            look={blockLook(view.markupStyle)}
            typewriter
            placeholder={t('editor.text.typewriter.placeholder')}
            onCancel={() => setDraft(null)}
            onCommit={(text, height) => void commitBlock(draft, text, height)}
          />
        ) : (
          // «Добавить текст» — тот же редактор рамки, что у «Редактировать
          // текст», только пустой: ручки, перенос строк и направляющие те же.
          <TextFrameEditor
            key={`block-${draft.page}-${draft.rect.left}-${draft.rect.top}`}
            box={draftBox}
            scale={scale}
            page={draft.page}
            frame={null}
            rect={draft.rect}
            startMode="text"
            neighbors={neighbors}
            pageSize={sizeOf(draft.page)}
            initialStyle={initialStyle}
            onCommit={(edit) => void commitFrame(edit, t('editor.text.block.title'))}
            onCancel={() => setDraft(null)}
          />
        ))}

      {menu && <ContextMenu position={menu.position} actions={menu.actions} onClose={() => setMenu(null)} />}
    </>
  );
}

