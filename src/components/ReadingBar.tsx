/**
 * Панель режима чтения.
 *
 * В полноэкранном режиме строки состояния нет, а без неё ночной режим и
 * поворот вида стали бы недостижимы. Поэтому панель появляется вместе с
 * режимом и исчезает вместе с ним.
 *
 * Сама она нажатий под собой не перехватывает: под ней остаётся документ, и
 * текст выделяется обычным движением мыши.
 */

import { Moon, RotateCcw, RotateCw, Shrink, Sun } from 'lucide-react';

import { useView } from '../app/view';
import { IconButton } from './ui';
import { useLang } from '../lang/react';

export function ReadingBar() {
   const { t } = useLang();
  const view = useView();

  return (
    <div className="pointer-events-none fixed inset-x-0 bottom-5 z-40 flex justify-center px-4">
      <div className="pointer-events-auto flex items-center gap-1 rounded-full border border-line bg-sunken/95 px-2 py-1 shadow-xl backdrop-blur">
        <IconButton
          icon={view.nightMode ? <Sun className="h-4 w-4" /> : <Moon className="h-4 w-4" />}
          label={view.nightMode ? t('shell.statusBar.lightMode') : t('shell.statusBar.nightMode')}
          size="sm"
          active={view.nightMode}
          onClick={() => view.setNightMode(!view.nightMode)}
        />
        <IconButton
          icon={<RotateCcw className="h-4 w-4" />}
          label={t('shell.statusBar.rotateLeft')}
          size="sm"
          // Знак поворота — в подсветке кнопки: обе горели всегда.
          active={view.viewRotation === 270}
          onClick={() => view.rotateView(-90)}
        />
        <IconButton
          icon={<RotateCw className="h-4 w-4" />}
          label={t('shell.statusBar.rotateRight')}
          size="sm"
          active={view.viewRotation === 90}
          onClick={() => view.rotateView(90)}
        />
        <span className="mx-1 h-4 w-px bg-panel" />
        <IconButton
          icon={<Shrink className="h-4 w-4" />}
          label={t('viewer.exitFullscreen')}
          size="sm"
          onClick={() => view.setReadingMode(false)}
        />
        <span className="pr-1 text-[11px] text-muted">{t('viewer.f11ExitHint')}</span>
      </div>
    </div>
  );
}
