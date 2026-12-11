/**
 * Недавние файлы на пустом экране.
 *
 * Список лежит под кнопкой «Выбрать файлы»: заходить в папку каждый раз,
 * когда нужен один и тот же документ, — лишний круг.
 *
 * Файл могли переименовать, переместить или удалить. Поэтому перед
 * открытием проверяем, что он на месте, а если нет — убираем его из
 * списка и говорим об этом: молча исчезающая строка выглядит как ошибка.
 */

import { useState } from 'react';

import * as api from '../api/client';
import { forgetRecentFile, readRecentFiles, type RecentFile } from '../app/recent';
import { useStore } from '../app/store';
import { useLang } from '../lang/react';

export function RecentFiles() {
   const { t } = useLang();
  const { openFiles, notify } = useStore();
  const [files, setFiles] = useState<RecentFile[]>(() => readRecentFiles());
  if (files.length === 0) return null;

  const open = async (file: RecentFile) => {
    const stat = await api.fileStat(file.path).catch(() => null);
    if (!stat?.exists) {
      forgetRecentFile(file.path);
      setFiles(readRecentFiles());
      notify({
        kind: 'error',
        title: t('viewer.fileGone'),
        detail: file.path,
      });
      return;
    }
    await openFiles([file.path]);
  };

  return (
    <div className="w-full max-w-md rounded-xl border border-line bg-base p-3">
      <p className="mb-2 text-[11px] font-medium text-secondary">{t('shell.titleBar.list.recent')}</p>
      <ul className="max-h-48 space-y-0.5 overflow-y-auto">
        {files.map((file) => (
          <li key={file.path}>
            <button
              type="button"
              onClick={() => void open(file)}
              title={file.path}
              className="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 text-left transition-colors hover:bg-raised"
            >
              <span className="min-w-0 flex-1 truncate text-xs text-primary">{file.name}</span>
              {file.pageCount > 0 && (
                <span className="shrink-0 text-[11px] text-faint">{t('viewer.pageCountShort', { n: file.pageCount })}</span>
              )}
            </button>
          </li>
        ))}
      </ul>
    </div>
  );
}
