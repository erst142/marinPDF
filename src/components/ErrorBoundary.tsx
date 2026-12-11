/**
 * Страховка от падения интерфейса.
 *
 * Ошибка в рендере одного экрана не должна убивать всё приложение: человек
 * терял открытые документы и работу, за которую ещё не сохранил. Поэтому
 * корень обёрнут границей: упавшее место заменяется экраном восстановления,
 * где видно, что именно сломалось, и есть одна кнопка — «Перезагрузить
 * интерфейс».
 *
 * Перед перезагрузкой пути открытых документов кладутся в хранилище: после
 * перезапуска приложение откроет их снова, и человек не потеряет то, над чем
 * работал.
 */

import { Component, type ErrorInfo, type ReactNode } from 'react';

import { openPathsForRecovery, storeRecoveryPaths } from '../app/recovery';
import { t } from '../lang/core';
import { Button } from './ui';

interface Props {
  children: ReactNode;
}

interface State {
  error: Error | null;
  /** Стек компонентов: показываем по запросу, а не сразу. */
  stack: string | null;
}

export class ErrorBoundary extends Component<Props, State> {
  state: State = { error: null, stack: null };

  static getDerivedStateFromError(error: Error): State {
    return { error, stack: null };
  }

  componentDidCatch(_error: Error, info: ErrorInfo) {
    this.setState({ stack: info.componentStack ?? null });
    // Пути сохраняем сразу, а не по кнопке: до перезагрузки человек может
    // закрыть окно, и тогда открыть документы снова будет нечем.
    storeRecoveryPaths(openPathsForRecovery());
  }

  /** Перезапуск интерфейса с возвратом к открытым документам. */
  private restart = () => {
    storeRecoveryPaths(openPathsForRecovery());
    window.location.reload();
  };

  render() {
    const { error, stack } = this.state;
    if (!error) return this.props.children;

    const paths = openPathsForRecovery();

    return (
      <div className="flex h-screen items-center justify-center bg-base p-8 text-primary">
        <div className="w-full max-w-xl space-y-4 rounded-2xl border border-line bg-panel p-6">
          <div>
            <h1 className="text-base font-semibold">{t('shell.errorBoundary.title')}</h1>
            <p className="mt-1 text-xs leading-relaxed text-muted">
              {t('shell.errorBoundary.description')}
            </p>
          </div>

          <pre className="max-h-40 overflow-auto whitespace-pre-wrap rounded-lg bg-sunken p-3 font-mono text-[11px] leading-relaxed text-danger-fg">
            {error.message || String(error)}
          </pre>

          {stack && (
            <details className="text-[11px] text-muted">
              <summary className="cursor-pointer">{t('shell.errorBoundary.details')}</summary>
              <pre className="mt-2 max-h-40 overflow-auto whitespace-pre-wrap rounded-lg bg-sunken p-3 font-mono leading-relaxed">
                {stack}
              </pre>
            </details>
          )}

          {paths.length > 0 && (
            <div className="rounded-xl border border-line bg-base p-3">
              <p className="mb-1 text-xs font-medium text-secondary">{t('shell.errorBoundary.reopen')}</p>
              <ul className="space-y-0.5 text-[11px] text-muted">
                {paths.map((path) => (
                  <li key={path} className="truncate font-mono" title={path}>
                    {path}
                  </li>
                ))}
              </ul>
            </div>
          )}

          <div className="flex justify-end">
            <Button variant="primary" onClick={this.restart}>
              {t('shell.errorBoundary.reload')}
            </Button>
          </div>
        </div>
      </div>
    );
  }
}
