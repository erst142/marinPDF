/**
 * Рабочая область: панель слева, страницы по центру, панель инструмента справа.
 *
 * Сам показ страниц живёт в [`PageView`] — здесь только сборка и те состояния,
 * до которых просмотрщик не доходит: пустой экран, запрос пароля и ошибка
 * открытия.
 */

import { AlertTriangle, FolderOpen, KeyRound } from 'lucide-react';
import { useEffect, useLayoutEffect, useRef, useState } from 'react';

import * as api from '../api/client';
import { useStore, type OpenDocument } from '../app/store';
import { useView } from '../app/view';
import { FormsBar } from './FormsBar';
import { LeftSidebar } from './LeftSidebar';
import { PageView } from './PageView';
import { RecentFiles } from './RecentFiles';
import { ToolHost } from './ToolHost';
import { Button, EmptyState, Field, Spinner, TextInput } from './ui';
import { useLang } from '../lang/react';

function PasswordGate({ doc }: { doc: OpenDocument }) {
   const { t } = useLang();
  const { dispatch, reload } = useStore();
  const [password, setPassword] = useState('');
  const [checking, setChecking] = useState(false);

  const submit = async () => {
    setChecking(true);
    dispatch({ type: 'set-password', id: doc.id, password });
    await reload(doc.id);
    setChecking(false);
  };

  return (
    <div className="flex min-w-0 flex-1 items-center justify-center bg-panel/40 p-8">
      <div className="w-full max-w-sm space-y-4 rounded-2xl border border-line bg-base p-6">
        <div className="flex items-center gap-3">
          <span className="flex h-10 w-10 items-center justify-center rounded-xl bg-warning-soft text-warning-fg">
            <KeyRound className="h-5 w-5" />
          </span>
          <div>
            <h3 className="text-sm font-semibold text-primary">{t('tools.protect.protectedTitle')}</h3>
            <p className="text-xs text-muted">{t('viewer.passwordPrompt')}</p>
          </div>
        </div>

        {/* Метка видимая: без неё поле было безымянным, и экранная
            читалка читала его как «поле ввода». */}
        <Field label={t('tools.batch.password')}>
          <TextInput value={password} onChange={setPassword} type="password" />
        </Field>

        <Button variant="primary" full loading={checking} onClick={submit}>
          {t('common.open')}</Button>

        {doc.error && (
          <p role="alert" className="text-[11px] leading-relaxed text-danger-fg">
            {doc.error}
          </p>
        )}
      </div>
    </div>
  );
}

export function Workspace() {
   const { t } = useLang();
  const { active, documents, openFiles, reload } = useStore();
  const view = useView();
  // Отдельно: `view` меняется на каждом кадре, а нужна одна функция.
  const { setDocument, forgetPosition } = view;

  // Смена документа: страница — его собственная.
  //
  // Раньше номер страницы был один на всё окно, и новая книга открывалась там,
  // где кончилась предыдущая: человек попадал в середину чужой книги, а
  // запрос прокрутки от прошлого документа уезжал и на новый.
  //
  // `useLayoutEffect`, а не `useEffect`: сброс должен случиться **до** первой
  // отрисовки нового документа, иначе мелькнул бы старый номер страницы.
  useLayoutEffect(() => {
    setDocument(active?.id ?? null);
  }, [active?.id, setDocument]);

  // Закрытый документ — его положение в просмотре больше не нужно: вкладки с
  // тем же идентификатором больше не будет, а память под неё — лишняя.
  const openIds = useRef(new Set<string>());
  useEffect(() => {
    const now = new Set(documents.map((doc) => doc.id));
    for (const id of openIds.current) {
      if (!now.has(id)) forgetPosition(id);
    }
    openIds.current = now;
  }, [documents, forgetPosition]);

  // Панель слева остаётся на месте всегда — даже на пустом экране. Иначе
  // содержимое прыгало бы вбок при открытии первого документа.
  //
  // Панель инструмента — соседняя колонка справа, а не окно поверх документа:
  // почти всё, что спрашивает инструмент, сверяют с самим документом, и
  // закрывать его ради этого незачем. Свойства документа живут в левой панели.
  const frame = (children: React.ReactNode) => (
    // `min-w-0` здесь обязателен, и не ради вида.
    //
    // Это flex-элемент, а у такого `min-width` по умолчанию равен `auto`: он
    // не может стать уже своего содержимого. Широкая лента страниц раздвигала
    // его изнутри, он разрастался следом — и область просмотра получала ширину
    // не окна, а всего документа. Переполнения не возникало, `overflow` внутри
    // оставался не у дел, а горизонтальная прокрутка не появлялась вовсе.
    //
    // Наружу это выходило так: «Рука» тянет документ вверх и вниз, но не вбок,
    // будто у неё отнялась одна ось. На листах A4 при обычном увеличении не
    // видно — лента и так шире окна; проявилось на документе из обрезанных
    // сканов, где страницы узкие, а окно на широком мониторе большое.
    // В полноэкранном режиме чтения боковых панелей нет: остаётся только
    // документ, и панель инструмента уводит его в сторону.
    <div className="flex min-h-0 min-w-0 flex-1">
      {!view.readingMode && <LeftSidebar doc={active} />}
      {children}
      {!view.readingMode && <ToolHost />}
    </div>
  );

  if (!active) {
    return frame(
      <div className="flex min-w-0 flex-1 items-center justify-center bg-panel/40">
        <div className="flex w-full flex-col items-center gap-6 px-8">
          <EmptyState
            icon={<FolderOpen className="h-6 w-6" />}
            title={t('viewer.openTitle')}
            description={t('viewer.openDescription')}
            action={
              <Button
                variant="primary"
                icon={<FolderOpen className="h-4 w-4" />}
                onClick={async () => {
                  const paths = await api.pickFiles([api.READABLE_FILTER], true);
                  if (paths.length) await openFiles(paths);
                }}
              >
                {t('viewer.chooseFiles')}</Button>
            }
          />
          <RecentFiles />
        </div>
      </div>,
    );
  }

  // Окно пароля — по коду ошибки, а не по совпадению в тексте: формулировка
  // ядра может измениться, а «/парол/i» поймал бы и чужую ошибку.
  if (
    active.errorCode === 'PASSWORD_REQUIRED' ||
    active.errorCode === 'WRONG_PASSWORD'
  ) {
    return frame(<PasswordGate doc={active} />);
  }

  if (active.error) {
    return frame(
      <div className="flex min-w-0 flex-1 items-center justify-center bg-panel/40">
        <EmptyState
          icon={<AlertTriangle className="h-6 w-6 text-danger-fg" />}
          title={t('viewer.openFailedTitle')}
          description={active.error}
          // Ошибка без выхода — тупик: человек видит текст и не знает, что
          // делать. Повторить — на случай, если файл был занят или недоступен
          // миг; выбрать другой — если этот файл не подходит вовсе.
          action={
            <div className="flex flex-wrap items-center justify-center gap-2">
              <Button
                variant="primary"
                icon={<FolderOpen className="h-4 w-4" />}
                onClick={async () => {
                  const paths = await api.pickFiles([api.READABLE_FILTER], true);
                  if (paths.length) await openFiles(paths);
                }}
              >
                {t('viewer.chooseAnotherFile')}</Button>
              <Button onClick={() => void reload(active.id)}>{t('settings.environment.retry')}</Button>
            </div>
          }
        />
      </div>,
    );
  }

  if (active.loading || !active.info) {
    return frame(
      <div className="flex min-w-0 flex-1 items-center justify-center gap-2 bg-panel/40 text-xs text-muted">
        <Spinner className="h-3.5 w-3.5" />
        {t('viewer.readingDocument')}</div>,
    );
  }

  // `key` только по вкладке — **не** по пути файла.
  //
  // Путь меняется от каждой правки «на месте»: разметка теперь ложится в
  // документ сама, и с ключом по пути просмотрщик пересоздавался после каждого
  // штриха. Со всеми последствиями: прокрутка уезжала в начало (документ
  // «прыгал на первую страницу»), растры и текстовый слой начинали грузиться
  // заново (мигание), а выделение мышью переставало работать до тех пор, пока
  // слой не подгрузится снова.
  //
  // Кэши сбрасывает сам просмотрщик — по смене пути, точечно и без потери
  // прокрутки.
  return frame(
    <div className="relative flex min-h-0 min-w-0 flex-1">
      <PageView key={active.id} doc={active} />
      <FormsBar />
    </div>,
  );
}
