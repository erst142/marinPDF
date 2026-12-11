import {StrictMode} from 'react';
import {createRoot} from 'react-dom/client';
import App from './App.tsx';
import {preloadCursors} from './app/cursors.ts';
import {initLocale} from './lang/core';
import './index.css';

// Значки курсоров читаются заранее: взятый инструмент должен показать свой
// курсор сразу, а не после того, как браузер загрузит картинку.
preloadCursors();

// Язык — до React: окно показывается через сотню миллисекунд, и надписи,
// которые рисуются без провайдера (граница ошибок, окно прогресса), должны
// говорить на том же языке, что и весь интерфейс.
initLocale();

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
