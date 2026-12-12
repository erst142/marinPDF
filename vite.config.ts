import tailwindcss from '@tailwindcss/vite';
import react from '@vitejs/plugin-react';
import path from 'path';
import { defineConfig } from 'vite';

export default defineConfig({
  plugins: [react(), tailwindcss()],

  // Кэш оптимизации зависимостей — рядом с проектом, а не в node_modules.
  //
  // У сессий node_modules общий (junction), а кэш Vite зависит от
  // конфигурации: у каждой сессии свой порт, значит свой хэш. Общий кэш
  // заставлял бы сессии бесконечно переоптимизировать зависимости друг за
  // другом и ронять dev-сервер.
  cacheDir: '.vite-cache',

  resolve: {
    alias: {
      // `import.meta.dirname`, а не `__dirname`: с Vite 8 конфиг собирается как
      // ES-модуль, где `__dirname` нет — Vite подставлял замену и предупреждал
      // об этом. Node 20.11 и новее отдаёт `import.meta.dirname` сам.
      '@': path.resolve(import.meta.dirname, 'src'),
    },
  },

  // Сообщения сборщика Rust не должны затираться: при ошибке компиляции ядра
  // Vite иначе очистит экран, и текст ошибки просто не увидеть.
  clearScreen: false,

  server: {
    // Адрес обязан совпадать с devUrl в tauri.conf.json: для политики
    // безопасности localhost и 127.0.0.1 — разные источники, и директива
    // 'self' их не отождествляет.
    //
    // Берём именно IPv4-петлю 127.0.0.1, а не 'localhost'. На этой машине
    // 'localhost' резолвится в ::1, а IPv6-петля не принимает соединений
    // (последствие локального прокси-клиента) — Vite садился на ::1, и ни
    // webview, ни проверка готовности Tauri до него не достукивались. IPv4
    // 127.0.0.1 работает всюду, поэтому вариант ещё и переносимее.
    host: '127.0.0.1',

    // Порт задаёт переменная MARINPDF_DEV_PORT: своя сессия — свой порт.
    // Без этого вторая сессия не запустит приложение: strictPort не даёт
    // Vite молча уйти на соседний порт, а Tauri идёт по devUrl из
    // tauri.conf.json.
    //
    // Значение по умолчанию — 1420, как в tauri.conf.json: без переменной
    // окружения всё работает как раньше.
    port: Number(process.env.MARINPDF_DEV_PORT) || 1420,
    strictPort: true,

    watch: {
      // Каталог сборки Rust наблюдению не подлежит.
      //
      // Cargo пишет туда .dll и .exe, Windows держит их заблокированными на
      // время записи, и наблюдатель Vite падает с EBUSY — вместе со всем
      // процессом `tauri dev`. За изменениями в src-tauri следит сам Tauri,
      // так что дублировать эту работу не нужно и вредно.
      ignored: ['**/src-tauri/**', '**/dist/**'],
    },
  },

  build: {
    // Webview на Windows — это Edge на Chromium, старые браузеры собирать не
    // под кого.
    target: 'chrome110',
    // Карты кода в отладочной сборке помогают читать ошибки из окна
    // приложения, а не гадать по минифицированным именам.
    sourcemap: !!process.env.TAURI_ENV_DEBUG,
    // Три страницы: основная, загрузочная и окно прогресса.
    //
    // Загрузочная нужна для того, чтобы при запуске не было белого экрана:
    // она рисуется мгновенно (никакого скрипта), а основное окно открывается
    // уже потом — развёрнутым. Без второй страницы сборщик положил бы в
    // `dist` только `index.html`, и окно загрузки не нашло бы свой файл.
    //
    // Окно прогресса — для конвертации и объединения из проводника: там
    // нужен свой скрипт (подписка на ход работы), но не редактор.
    rollupOptions: {
      input: {
        main: path.resolve(import.meta.dirname, 'index.html'),
        splash: path.resolve(import.meta.dirname, 'splash.html'),
        progress: path.resolve(import.meta.dirname, 'progress.html'),
      },
    },
  },
});
