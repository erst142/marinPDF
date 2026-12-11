/**
 * Пустые страницы: найти и удалить.
 *
 * Ядро умеет только сказать, какие страницы пустые. Решать за человека нельзя:
 * лист с одним словом в углу ядро тоже считает пустым, а человек знает, что
 * это не пустой лист. Поэтому находки показываются миниатюрами, а галочки
 * снимает человек.
 *
 * Удаление — правка «на месте»: документ пересобирается и показывается уже
 * без этих листов, а в файл попадёт по «Сохранить».
 */

import { FileX } from 'lucide-react';
import { useState } from 'react';

import * as api from '../../api/client';
import { thumbnailUrl } from '../../api/pages';
import type { BlankPageInfo } from '../../api/types';
import { useStore } from '../../app/store';
import { useLang } from '../../lang/react';
import { Button, Callout, Checkbox, EmptyState } from '../ui';
import { ToolPanel, sourceOf, useOperation } from './common';

interface ToolProps {
  onClose: () => void;
}

export function BlankPagesTool({ onClose }: ToolProps) {
  const { t } = useLang();
  const { active, notify, editInPlace } = useStore();
  const operation = useOperation<BlankPageInfo[] | boolean>();
  const [found, setFound] = useState<BlankPageInfo[]>([]);
  const [checked, setChecked] = useState<number[]>([]);

  if (!active?.info) return null;

  const toggle = (page: number) => {
    setChecked((current) =>
      current.includes(page) ? current.filter((item) => item !== page) : [...current, page],
    );
  };

  const find = async () => {
    const pages = await operation.run(() => api.detectBlankPages(sourceOf(active)));
    // Операция одна на оба действия, поэтому результат — объединение: список
    // пустых листов при поиске и «сделано» при удалении.
    if (!pages || !Array.isArray(pages)) return;
    setFound(pages);
    // Отмечаем всё: обычно человек убирает все найденные листы, а лишнее
    // снимет галочкой.
    setChecked(pages.map((item) => item.page));
    notify({
      kind: pages.length > 0 ? 'info' : 'success',
      title:
        pages.length > 0
          ? t('tools.blank.foundCount', { count: pages.length })
          : t('tools.blank.noneFound'),
    });
  };

  const remove = async () => {
    if (checked.length === 0) return;
    const pages = checked.toSorted((left, right) => left - right);
    const done = await operation.run(() =>
      editInPlace(active, t('tools.blank.removeTitle'), (source, output) =>
        api.removeBlankPages(source, pages, output),
      ),
    );
    if (!done) return;
    notify({
      kind: 'success',
      title: t('tools.blank.removedCount', { count: pages.length }),
      detail: t('tools.common.saveToApply'),
    });
    setFound([]);
    setChecked([]);
    onClose();
  };

  const token = active.pageToken;

  return (
    <ToolPanel
      wide
      title={t('tools.blank.title')}
      description={t('tools.blank.description')}
      icon={<FileX className="h-3.5 w-3.5" />}
      operation={operation}
      onRun={() => void (found.length === 0 ? find() : remove())}
      onClose={onClose}
      runLabel={found.length === 0 ? t('tools.blank.findAction') : t('tools.blank.removeAction')}
      disabled={found.length > 0 && checked.length === 0}
    >
      <div className="space-y-4">
        {found.length === 0 && (
          <>
            <Button variant="secondary" onClick={() => void find()} loading={operation.running}>
              {t('tools.blank.findAction')}
            </Button>
            <Callout>
              {t('tools.blank.hint')}
            </Callout>
          </>
        )}

        {found.length > 0 && (
          <>
            <div className="flex items-center justify-between gap-2">
              <p className="text-xs text-muted">
                {t('tools.blank.summary', { count: found.length, marked: checked.length })}
              </p>
              <Button variant="ghost" onClick={() => void find()} loading={operation.running}>
                {t('tools.blank.findAgain')}
              </Button>
            </div>

            <ul className="grid max-h-96 grid-cols-3 gap-3 overflow-y-auto">
              {found.map((item) => (
                <li key={item.page}>
                  <label
                    className="flex cursor-pointer flex-col gap-2 rounded-xl border border-line bg-base p-2 transition-colors hover:border-line-strong"
                    title={t('tools.blank.pageLabel', { page: item.page })}
                  >
                    <span className="block overflow-hidden rounded-lg bg-sunken">
                      {token ? (
                        <img
                          src={thumbnailUrl(token, item.page, 140)}
                          alt={t('tools.blank.pageLabel', { page: item.page })}
                          className="mx-auto block h-32 w-auto"
                          loading="lazy"
                        />
                      ) : (
                        <span className="flex h-32 items-center justify-center text-xs text-faint">
                          {item.page}
                        </span>
                      )}
                    </span>
                    <Checkbox
                      checked={checked.includes(item.page)}
                      onChange={() => toggle(item.page)}
                      label={t('tools.blank.pageLabel', { page: item.page })}
                    />
                  </label>
                </li>
              ))}
            </ul>

            <Callout kind="warning">
              {t('tools.common.saveToApplyWarning')}
            </Callout>
          </>
        )}

        {found.length === 0 && Array.isArray(operation.result) && operation.result.length === 0 && (
          <EmptyState
            icon={<FileX className="h-5 w-5" />}
            title={t('common.nothingFound')}
            description={t('tools.blank.emptyDescription')}
          />
        )}
      </div>
    </ToolPanel>
  );
}
