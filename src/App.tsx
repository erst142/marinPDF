/**
 * Корневой компонент: собирает каркас окна и подключает перетаскивание файлов.
 *
 * Порядок провайдеров важен: настройки читаются из хранилища браузера ещё до
 * первой отрисовки, а разметка и состояние просмотра нужны и ленте, и строке
 * состояния — поэтому они оборачивают всё окно, а не только область страниц.
 *
 * Язык стоит сразу под настройками и выше всех остальных: провайдеры стора,
 * разметки, рецензирования и форм берут перевод из контекста прямо в своём
 * теле, и провайдер языка обязан быть над ними. Иначе useLang падает с
 * «useLang используется вне LangProvider», и окно открывается экраном
 * восстановления.
 */

import { useEffect, useRef, useState } from 'react';

import * as api from './api/client';
import { isTypingTarget, letterOf, SIGNALS } from './app/hotkeys';
import { LangProvider, useLang } from './lang/react';
import { FormsProvider } from './app/forms';
import { MarkupProvider } from './app/markup';
import { ReviewProvider } from './app/review';
import { SettingsProvider, useSettings } from './app/settings';
import { StoreProvider, useStore } from './app/store';
import { ThemeProvider } from './app/theme';
import { useView, ViewProvider } from './app/view';
import { CommandPalette } from './components/CommandPalette';
import { PageOrganizer } from './components/organizer/PageOrganizer';
import { ErrorBoundary } from './components/ErrorBoundary';
import { HotkeysDialog } from './components/HotkeysDialog';
import { ReviewPanel } from './components/ReviewPanel';
import { ReadingBar } from './components/ReadingBar';
import { Ribbon } from './components/Ribbon';
import { Notices } from './components/Shell';
import { StatusBar } from './components/StatusBar';
import { TitleBar } from './components/TitleBar';
import { UnsavedChangesDialog } from './components/UnsavedChangesDialog';
import { ExternalResourcesDialog } from './components/ExternalResourcesDialog';
import { Workspace } from './components/Viewer';
import { Callout } from './components/ui';

function Shell() {
  const { openFiles, notify } = useStore();
  const settings = useSettings();
  const { t } = useLang();
  // Полноэкранный режим чтения: окно отдаёт только документ.
  const view = useView();
  const [pdfiumReady, setPdfiumReady] = useState<boolean | null>(null);
  const [webMode, setWebMode] = useState(false);
  const [paletteOpen, setPaletteOpen] = useState(false);
  const [hotkeysOpen, setHotkeysOpen] = useState(false);
  const [organizerOpen, setOrganizerOpen] = useState(false);

  useEffect(() => {
    if (!api.isDesktop()) {
      setWebMode(true);
      return;
    }
    api
      .environment()
      .then((env) => {
        setPdfiumReady(env.pdfiumReady);
        // Подпись примечаний по умолчанию — имя учётной записи, как в Word.
        // Только пока человек не задал своё: переписывать его выбор незачем.
        if (!settings.reviewAuthor.trim() && env.userName) settings.setReviewAuthor(env.userName);
        if (!env.pdfiumReady) {
          notify({
            kind: 'error',
            title: t('app.pdfiumMissing.title'),
            detail: t('app.pdfiumMissing.detail'),
          });
        }
      })
      .catch(() => setPdfiumReady(false));
    // Один раз при запуске: окружение опрашивается долго, а подпись нужна
    // только как начальное значение.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [notify]);

  // Прогрев принтера при запуске — по настройке.
  //
  // По умолчанию выключено: принтер выходит из сна при каждом запуске, а
  // печатают далеко не всегда. Включивший галочку получает печать без
  // ожидания: соединение с принтером поднимается заранее, пока человек
  // читает документ.
  //
  // Эффект срабатывает и на включении галочки: соединение поднимется сразу,
  // а не только при следующем запуске.
  useEffect(() => {
    if (!api.isDesktop() || !settings.print.warmUpOnStart) return;
    let cancelled = false;
    api
      .listPrinters()
      .then((list) => {
        if (cancelled) return;
        // Принтер из настроек, а если он не задан — тот, что Windows считает
        // своим.
        const chosen =
          list.find((item) => item.name === settings.print.printer) ??
          list.find((item) => item.isDefault) ??
          list[0];
        if (chosen) void api.warmUpPrinter(chosen.name).catch(() => undefined);
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
    };
  }, [settings.print.warmUpOnStart, settings.print.printer]);

  // Главное окно показываем, когда интерфейс уже нарисован.
  //
  // До этого момента окно скрыто, а человек видит загрузочное — так не бывает
  // белой вспышки на запуске. Два кадра, а не один: `requestAnimationFrame`
  // срабатывает до отрисовки, и окно показалось бы ещё пустым.
  useEffect(() => {
    if (!api.isDesktop()) return;
    let inner = 0;
    const outer = requestAnimationFrame(() => {
      inner = requestAnimationFrame(() => {
        void api.appReady();
      });
    });
    return () => {
      cancelAnimationFrame(outer);
      cancelAnimationFrame(inner);
    };
  }, []);

  // Окно на весь экран — вместе с режимом чтения.
  //
  // Скрытой обвязки мало: режим обещает «полноэкранный», и без полноэкранного
  // окна обещание не сдержано — документ занимает ту же площадь, что и раньше.
  //
  // Эффект — на само значение режима: вызов на каждом рендере гонял бы окно
  // туда-сюда.
  useEffect(() => {
    void api.setFullscreen(view.readingMode).catch(() => undefined);
  }, [view.readingMode]);

  // Полноэкранный режим чтения: F11. Слушатель живёт здесь, а не в строке
  // состояния: в самом режиме строки состояния нет, а выйти из него надо.
  //
  // Значение режима держим в ссылке, чтобы не переподписывать слушатель на
  // каждом рендере.
  const readingRef = useRef(view.readingMode);
  readingRef.current = view.readingMode;
  const setReadingModeRef = useRef(view.setReadingMode);
  useEffect(() => {
    setReadingModeRef.current = view.setReadingMode;
  }, [view.setReadingMode]);

  // Ctrl+K открывает палитру инструментов из любого места, F1 — подсказку по
  // горячим клавишам.
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'F1' && !event.ctrlKey && !event.metaKey) {
        event.preventDefault();
        setHotkeysOpen((open) => !open);
        return;
      }
      // F11 — полноэкранный режим чтения. Как в Acrobat: окно отдаёт только
      // документ, а та же клавиша возвращает обвязку.
      if (event.key === 'F11' && !event.ctrlKey && !event.metaKey && !event.altKey && !event.shiftKey) {
        event.preventDefault();
        setReadingModeRef.current(!readingRef.current);
        return;
      }
      // В поле ввода сочетание принадлежит полю, а не палитре инструментов.
      if (isTypingTarget(event.target)) return;
      if ((event.ctrlKey || event.metaKey) && letterOf(event) === 'k') {
        event.preventDefault();
        setPaletteOpen((open) => !open);
        return;
      }
      // Ctrl+Shift+O — органайзер страниц. Пока окно открыто, клавиши
      // забирает оно само и этим сочетанием закрывается.
      if (
        (event.ctrlKey || event.metaKey) &&
        event.shiftKey &&
        !event.altKey &&
        letterOf(event) === 'o'
      ) {
        event.preventDefault();
        setOrganizerOpen((open) => !open);
      }
    };
    const onSignal = () => setHotkeysOpen(true);
    window.addEventListener('keydown', onKey);
    window.addEventListener(SIGNALS.showHotkeys, onSignal);
    return () => {
      window.removeEventListener('keydown', onKey);
      window.removeEventListener(SIGNALS.showHotkeys, onSignal);
    };
  }, []);

  // Перетаскивание файлов в окно. Tauri отдаёт нативное событие с путями —
  // браузерный `drop` в этом окружении путей не содержит.
  useEffect(() => {
    if (!api.isDesktop()) return;
    let stop: (() => void) | undefined;

    (async () => {
      const { getCurrentWebview } = await import('@tauri-apps/api/webview');
      stop = await getCurrentWebview().onDragDropEvent((event) => {
        if (event.payload.type === 'drop' && event.payload.paths.length) {
          void openFiles(event.payload.paths);
        }
      });
    })().catch(() => undefined);

    return () => stop?.();
  }, [openFiles]);

  return (
    <div className="flex h-screen flex-col overflow-hidden bg-base font-sans text-primary">
      {/* Кастомная строка заголовка вместо системной рамки — только на
          десктопе: в браузере окном управляет сам браузер. */}
      {api.isDesktop() && !view.readingMode && <TitleBar />}
      {!view.readingMode && (
        <Ribbon
          onOpenPalette={() => setPaletteOpen(true)}
          organizerOpen={organizerOpen}
          onOpenOrganizer={() => setOrganizerOpen(true)}
        />
      )}

      {webMode ? (
        <div className="flex flex-1 items-center justify-center p-8">
          <div className="max-w-md">
            <Callout kind="warning" title={t('app.browserMode.title')}>
              {t('app.browserMode.text')} {t('app.browserMode.hint')}{' '}
              <code>npm run tauri:dev</code>.
            </Callout>
          </div>
        </div>
      ) : (
        <main className="flex min-h-0 flex-1 overflow-hidden">
          <Workspace />
        </main>
      )}
      {!view.readingMode && <StatusBar pdfiumReady={pdfiumReady} />}
      {view.readingMode && <ReadingBar />}
      <CommandPalette
        open={paletteOpen}
        onClose={() => setPaletteOpen(false)}
        onOpenOrganizer={() => setOrganizerOpen(true)}
      />
      <PageOrganizer open={organizerOpen} onClose={() => setOrganizerOpen(false)} />
      <ReviewPanel />
      {hotkeysOpen && <HotkeysDialog onClose={() => setHotkeysOpen(false)} />}
      <Notices />
      <UnsavedChangesDialog />
      <ExternalResourcesDialog />
    </div>
  );
}

export default function App() {
  // Граница ошибок — снаружи всего: упасть может и провайдер, и сам корень.
  // Документы при этом не теряются — их пути лежат в хранилище, и после
  // перезагрузки приложение откроет их снова.
  return (
    <ErrorBoundary>
      <SettingsProvider>
        <LangProvider>
          <ThemeProvider>
            <StoreProvider>
              <ViewProvider>
                <MarkupProvider>
                  <ReviewProvider>
                    <FormsProvider>
                      <Shell />
                    </FormsProvider>
                  </ReviewProvider>
                </MarkupProvider>
              </ViewProvider>
            </StoreProvider>
          </ThemeProvider>
        </LangProvider>
      </SettingsProvider>
    </ErrorBoundary>
  );
}
