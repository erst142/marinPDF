; Установщик marinPDF: хуки установки и оформление.
;
; Файл подключает сам Tauri — bundle.windows.nsis.installerHooks в
; tauri.conf.json — и подставляет его по абсолютному пути. Это единственный
; способ добавить свой код в установщик: NSIS ищет относительные §!include§
; и §File§ не от каталога включающего файла, а от рабочего каталога сборки,
; где лежит служебный installer.nsi. Поэтому свой код — здесь, в одном
; файле, а не рядом отдельным файлом.
;
; В шаблоне подключение перенесено ниже блока define'ов: там становятся
; известны §${PRODUCTNAME}§, §${VERSION}§, §${SIDEBARIMAGE}§, а функции
; компилируются сразу при подключении.
;
; ---------------------------------------------------------------------------
; 1. Хуки установки
; ---------------------------------------------------------------------------
;
; Tauri вставляет в свой installer.nsi четыре макроса, если они определены:
; NSIS_HOOK_PREINSTALL, NSIS_HOOK_POSTINSTALL, NSIS_HOOK_PREUNINSTALL,
; NSIS_HOOK_POSTUNINSTALL. Сами хуки здесь — только перечень вставок, а каждое
; дело живёт своим макросом. Новое (пункты контекстного меню проводника,
; значок документа PDF) добавляется так же: пара макросов
; MARINPDF_<ЧТО>_INSTALL / MARINPDF_<ЧТО>_UNINSTALL и по строке в хуках ниже.
;
; Файл сохранён в UTF-8 с меткой порядка байтов: без неё makensis читает его в
; кодировке системы, и кириллица в строках реестра превратилась бы в мусор.

; Класс файла PDF — имя ассоциации из tauri.conf.json (§fileAssociations[].name§):
; Tauri пишет её ключом Software\Classes\<имя> (макрос APP_ASSOCIATE). Сменив
; имя там, смените и здесь — иначе глаголы лягут в класс, которого нет.
!define MARINPDF_PDF_CLASS "PDF Document"

; Печать из проводника, когда marinPDF — программа для PDF.
;
; §print§ — пункт «Печать» в меню файла, §printto§ — файл, брошенный на значок
; принтера (его в меню не видно). Обрабатывает их §print::shell_request§:
; печать без окна нашим же путём и выход. Без этих ключей Windows на «Печать»
; отвечала ошибкой, а кнопка, звавшая этот глагол, — «Системная печать не
; удалась».
;
; Глаголы канонические, и текст пункта меню Windows подставляет сама, на языке
; системы, — поэтому своего не задаём.
!macro MARINPDF_PRINT_VERBS_INSTALL
  WriteRegStr SHCTX "Software\Classes\${MARINPDF_PDF_CLASS}\shell\print\command" "" '"$INSTDIR\${MAINBINARYNAME}.exe" --print "%1"'
  WriteRegStr SHCTX "Software\Classes\${MARINPDF_PDF_CLASS}\shell\printto\command" "" '"$INSTDIR\${MAINBINARYNAME}.exe" --print-to "%1" "%2" "%3" "%4"'
!macroend

; Удаление ассоциации (APP_UNASSOCIATE) снимает класс целиком, но на него
; не полагаемся: класс мог смениться между версиями.
!macro MARINPDF_PRINT_VERBS_UNINSTALL
  DeleteRegKey SHCTX "Software\Classes\${MARINPDF_PDF_CLASS}\shell\print"
  DeleteRegKey SHCTX "Software\Classes\${MARINPDF_PDF_CLASS}\shell\printto"
!macroend

; Значок документа PDF — свой, а не значок приложения.
;
; Tauri пишет §DefaultIcon§ класса как §marinpdf.exe,0§ и задать другой
; значок в §fileAssociations§ не даёт, поэтому после ассоциации (она идёт
; раньше хука) ключ переписывается. Файл — §resources\pdf-document.ico§
; (§bundle.resources§), собирает его §scripts\make-pdf-icon.ps1§: белый лист с
; загнутым углом и логотипом по центру, размеры от 16 до 256.
;
; При удалении класс снимает APP_UNASSOCIATE, и вместе с ним уходит этот
; ключ — своего макроса на удаление не нужно.
!macro MARINPDF_PDF_ICON_INSTALL
  ; Значение — §путь§,индекс: так его ждёт оболочка. Без кавычек путь с
  ; пробелами (например §C:\Program Files\marinPDF§) не разбирается, и
  ; Проводник рисует пустой лист.
  WriteRegStr SHCTX "Software\Classes\${MARINPDF_PDF_CLASS}\DefaultIcon" "" '"$INSTDIR\resources\pdf-document.ico",0'
!macroend

; Сообщаем оболочке, что ассоциации изменились.
;
; Сами ассоциации Tauri расставляет макросом APP_ASSOCIATE (файл
; tauri.conf.json → bundle.fileAssociations), и снимает при удалении
; APP_UNASSOCIATE. Но Проводник держит значки и список программ в кэше
; оболочки: без уведомления он показывает прежнее приложение до
; перезапуска проводника. Макрос UPDATEFILEASSOC вызывает
; SHChangeNotify(SHCNE_ASSOCCHANGED) — это стандартный способ.
;
; Глаголы «Печать» живут только у класса PDF: книгу печатать нечем, она
; сначала превращается в PDF.
!macro MARINPDF_ASSOC_REFRESH
  !insertmacro UPDATEFILEASSOC
!macroend

; Пункт «Создать → Документ PDF» в меню проводника.
;
; Список таких пунктов оболочка берёт из ключа §ShellNew§ у расширения, а как
; именно создавать файл, говорит одно из значений: §NullFile§ (пустой файл),
; §Data§ (байты шаблона прямо в реестре), §FileName§ (копия файла-шаблона) или
; §Command§ (запуск программы).
;
; Выбран §FileName§: шаблон лежит рядом с программой (§resources\blank.pdf§),
; и оболочка просто копирует его. Почему не §Data§: байты пришлось бы держать
; шестнадцатеричным слепком в макросе — такой слепок нечем ни прочесть, ни
; открыть в просмотрщике. Почему не §NullFile§: файл вышел бы нулевого
; размера, и открыть его было бы нечем.
;
; §ItemName§ — имя создаваемого файла без расширения («Документ PDF.pdf»).
; Подпись самого пункта меню оболочка берёт из описания класса файла
; (§description§ в §tauri.conf.json§), поэтому там написано по-русски.
;
; Шаблон собирает §ops::organize::create_blank§ — тот же код, что делает
; «Ctrl+N». Проверяет его тест §ops::organize::tests::шаблон_нового_pdf_читается§.
;
; Путь к шаблону — одиночными косыми. NSIS не сворачивает §\\§ в одиночную, и в
; реестре осталось бы §marinPDF\\resources\\blank.pdf§: такой путь оболочка не
; найдёт. Проверяет это §scripts\check-nsis-hooks.ps1§ — он собирает хуки и
; сверяет записанные значения с ожидаемыми.
!macro MARINPDF_SHELLNEW_INSTALL
  WriteRegStr SHCTX "Software\Classes\.pdf\ShellNew\ItemName" "" "Документ PDF"
  WriteRegStr SHCTX "Software\Classes\.pdf\ShellNew\FileName" "" "$INSTDIR\resources\blank.pdf"
!macroend

; Пункт «Создать» живёт в ключе расширения, и в нём лежат только наши
; значения: снимаем ключ целиком.
!macro MARINPDF_SHELLNEW_UNINSTALL
  DeleteRegKey SHCTX "Software\Classes\.pdf\ShellNew"
!macroend

; Пункт контекстного меню в новом меню Проводника Windows 11.
;
; Меню у Windows два, и регистрация у них разная:
;
; * классическое («Показать дополнительные параметры», Shift+F10) берёт глагол
;   из реестра — его пишет §ops::explorer§ по запросу из настроек;
; * новое (правый щелчок без Shift) показывает только команды, заведённые
;   пакетами MSIX: оболочка грузит COM-класс из пакета.
;
; Пакет ставит и снимает сама программа — §marinpdf.exe --register-shellext§.
; Так установщику не нужно знать про PowerShell и кавычки в путях, а человеку —
; про то, что Windows требует «режима разработчика» для неподписанных
; пакетов: отказ приходит текстом в настройки программы.
;
; Отказ не роняет установку: без «режима разработчика» пункт в новом меню
; просто не появится, и его можно включить позже — в настройках marinPDF.
!macro MARINPDF_SHELLEXT_INSTALL
  ; Интеграция с Проводником — по галочке на первом экране. В тихом режиме
  ; галочек нет, и значение задаёт .onInit: по умолчанию включаем.
  ; Значение 0 бывает только когда человек снял галочку сам.
  ${If} $MP_SHELLEXT = 1
    nsExec::ExecToLog '"$INSTDIR\${MAINBINARYNAME}.exe" --register-shellext'
  ${EndIf}
!macroend

; Снятие пакета: иначе после удаления программы в меню осталась бы строка,
; которая зовёт уже несуществующий файл.
!macro MARINPDF_SHELLEXT_UNINSTALL
  nsExec::ExecToLog '"$INSTDIR\${MAINBINARYNAME}.exe" --unregister-shellext'
!macroend

; Регистрация в списке приложений Windows.
;
; Пока приложение не записано в этот список, «Приложения по умолчанию» его
; не показывают: галочка «сделать просмотрщиком PDF по умолчанию» без этих
; записей ничего не меняет.
;
; Ключи — под пользователем (HKCU): установка у нас на одного человека, и
; права администратора для этого не нужны.
!macro MARINPDF_DEFAULTPDF_REGISTER
  ${If} $MP_DEFAULTPDF = 1
    WriteRegStr HKCU "Software\Classes\Applications\${MAINBINARYNAME}.exe\shell\open\command" "" '"$INSTDIR\${MAINBINARYNAME}.exe" "%1"'
    WriteRegStr HKCU "Software\Classes\Applications\${MAINBINARYNAME}.exe\supportedtypes" ".pdf" ""
    ; Свой значок у ProgID приложения. Когда Windows выбирает marinPDF
    ; программой по умолчанию, она пишет в UserChoice именно этот ProgID,
    ; и оболочка берёт значок оттуда. Без этого ключа Проводник рисует
    ; пустой лист — свой документный значок до этого был виден только
    ; пока UserChoice указывал на класс §PDF Document§.
    WriteRegStr HKCU "Software\Classes\Applications\${MAINBINARYNAME}.exe\DefaultIcon" "" '"$INSTDIR\resources\pdf-document.ico",0'
    WriteRegStr HKCU "Software\RegisteredApplications" "${PRODUCTNAME}" "Software\Classes\Applications\${MAINBINARYNAME}.exe"
  ${EndIf}
!macroend

; Кэш значков оболочки.
;
; Проводник держит значки в своём кэше, и после смены ассоциации показывает
; прежний. §SHCNE_ASSOCCHANGED§ говорит оболочке, что ассоциации изменились,
; но кэш значков он не чистит. §ie4uinit§ — штатная утилита Windows: §-show§
; перерисовывает значки, §-ClearIconCache§ чистит кэш. Без неё новый значок
; появлялся бы только после перезапуска Проводника.
!macro MARINPDF_ICON_CACHE_REFRESH
  nsExec::ExecToLog '"$SYSDIR\ie4uinit.exe" -show'
  nsExec::ExecToLog '"$SYSDIR\ie4uinit.exe" -ClearIconCache'
!macroend

!macro NSIS_HOOK_POSTINSTALL
  !insertmacro MARINPDF_PRINT_VERBS_INSTALL
  !insertmacro MARINPDF_SHELLNEW_INSTALL
  !insertmacro MARINPDF_DEFAULTPDF_REGISTER
  !insertmacro MARINPDF_PDF_ICON_INSTALL
  !insertmacro MARINPDF_ASSOC_REFRESH
  !insertmacro MARINPDF_ICON_CACHE_REFRESH
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro MARINPDF_PRINT_VERBS_UNINSTALL
  !insertmacro MARINPDF_SHELLNEW_UNINSTALL
  !insertmacro MARINPDF_SHELLEXT_UNINSTALL
  !insertmacro MARINPDF_ASSOC_REFRESH
!macroend

; ---------------------------------------------------------------------------
; 2. Оформление и свои экраны
; ---------------------------------------------------------------------------
;
; Экраны приветствия и «Готово» рисуем сами. У MUI2 картинка в углу и текст
; в один столбец: приложение в таком окне не узнаётся, и человек решает,
; что перед ним не тот установщик. Свой экран — панель с логотипом слева,
; текст справа.

; Палитра — как в приложении (src/index.css).
!define MP_BG      "FFFFFF"
!define MP_TEXT    "141416"
!define MP_MUTED   "5A5A66"

; Начертание — как в приложении.
;
; Chromium рисует 'Segoe UI' на Windows 11 как Segoe UI Variable: это новое
; начертание. GDI по тому же имени берёт старый Segoe UI 2005 года, и
; установщик, нарисованный GDI, выглядел иначе, чем приложение. Поэтому имя
; семейства указываем явно: Variable Text — основной текст, Variable Text
; Semibold — заголовок.
;
; На Windows 10 Variable нет: GDI вернёт ближайший Segoe UI, и установщик
; останется читаемым.
!define MP_FONT      "Segoe UI Variable Text"
!define MP_FONT_SEMI "Segoe UI Variable Text Semibold"

; Кегль своих экранов — как в приложении: основной текст 13–14 px, подписи
; 12 px. На пункт меньше прежнего текст читался мелко, и это было видно на
; снимках.
!define MP_SIZE_UI    10
!define MP_SIZE_TITLE 16
!define MP_SIZE_PATH  9

; Заголовок страницы рисует MUI2 в полосе шапки, и полоса низкая: наш
; заголовок (16 pt) в ней обрезался. У заголовка свой кегль — 12 pt.
!define MP_SIZE_HEADER 12

; Страницы MUI2: белый фон и наш текст вместо системных.
; /redef — потому что MUI2 задаёт эти значения в своём nsisconf.nsh, и
; повторное определение без него останавливает сборку.
!define /redef MUI_BGCOLOR   "FFFFFF"
!define /redef MUI_TEXTCOLOR  "141416"

; Окно установщика MUI2 — 493x312. Свой экран занимает верхние 493x261,
; кнопки «Далее» и «Отмена» внизу рисует MUI2.
!define MP_PAGE_W   493
!define MP_PAGE_H   261
!define MP_SIDE_W   150
!define MP_TEXT_X   170

Var MP_FontUI
Var MP_FontTitle
Var MP_FontPath
Var MP_FontHeader
Var MP_RUN_AFTER
Var MP_DESKTOP
Var MP_SHELLEXT
Var MP_DEFAULTPDF
Var MP_PATH
Var MP_OLD_VERSION
Var MP_INSTALL_MODE

; Старая версия: её снимаем перед установкой.
;
; MP_REMOVE_OLD — снимать или нет (решение человека на странице «уже
; установлено»), MP_OLD_VER — версия старой версии, MP_OLD_DIR — папка,
; MP_REMOVE_LINE — готовая строка «Будет удалена версия 0.1.4».
Var MP_REMOVE_OLD
Var MP_OLD_VER
Var MP_OLD_DIR
Var MP_REMOVE_LINE

; Ручки элементов своих экранов.
;
; Регистры $0-$9 к моменту выхода со страницы уже не те, что были при её
; создании: ими успела воспользоваться проверка версии. Поэтому ручки
; галочек и надписи с путем держим в переменных.
Var MP_CB_SHELLEXT
Var MP_CB_DESKTOP
Var MP_CB_DEFAULTPDF
Var MP_CB_RUNAFTER
Var MP_PATH_LABEL

; Строка этапа на странице установки.
Var MP_STAGE_DLG
Var MP_STAGE_LABEL
Var MP_STAGE_TEXT

; --- Шрифты ---------------------------------------------------------------

; Шрифты создаются один раз на весь мастер: страницы идут по очереди, а
; шрифт нужен и нашим экранам, и окну MUI2. CreateFont на каждой странице
; оставлял бы после себя лишние дескрипторы GDI.
;
; Это макросы, а не функции: ими пользуются и установщик, и деинсталлятор,
; а функция деинсталлятора может звать только un.-функции.
;
; Handle шрифта появляется только во время работы, поэтому назначить его
; элементу можно SendMessage'ом, а макросом при сборке — нельзя.
!macro MP_CreateFonts
  ${If} $MP_FontUI = 0
    CreateFont $MP_FontUI "${MP_FONT}" "${MP_SIZE_UI}" "400"
  ${EndIf}
  ${If} $MP_FontTitle = 0
    CreateFont $MP_FontTitle "${MP_FONT_SEMI}" "${MP_SIZE_TITLE}" "400"
  ${EndIf}
  ${If} $MP_FontPath = 0
    CreateFont $MP_FontPath "${MP_FONT}" "${MP_SIZE_PATH}" "400"
  ${EndIf}
  ${If} $MP_FontHeader = 0
    CreateFont $MP_FontHeader "${MP_FONT_SEMI}" "${MP_SIZE_HEADER}" "400"
  ${EndIf}
!macroend

; Шрифт окна MUI2: заголовок страницы и кнопки мастера.
;
; Заголовок и кнопки рисуют modern.exe и ядро NSIS — своими системными
; шрифтами. Рядом с нашими экранами они выглядели как чужой мастер, и
; человек решал, что перед ним не тот установщик.
;
; Это обычные элементы окна, а не рисунок, — шрифт им назначается SendMessage'ом.
!macro MP_ApplyChromeFonts
  ${If} $mui.Header.Text != 0
    SendMessage $mui.Header.Text ${WM_SETFONT} $MP_FontHeader 0
  ${EndIf}
  ${If} $mui.Button.Next != 0
    SendMessage $mui.Button.Next ${WM_SETFONT} $MP_FontUI 0
  ${EndIf}
  ${If} $mui.Button.Back != 0
    SendMessage $mui.Button.Back ${WM_SETFONT} $MP_FontUI 0
  ${EndIf}
  ${If} $mui.Button.Cancel != 0
    SendMessage $mui.Button.Cancel ${WM_SETFONT} $MP_FontUI 0
  ${EndIf}
!macroend

; Макрос SetLnkAppUserModelId приходит из utils.nsh, который кладёт Tauri.
; Заглушки здесь нет намеренно: макросы NSIS не видны через !ifndef, и
; повторное объявление ломает сборку («macro named ... already exists»).
; Макет и тест хуков объявляют заглушку сами — как это делает Tauri.

; Шапку MUI2 на своих экранах прячем: свой экран занимает всю страницу.
;
; У MUI2 есть готовые muiPageLoadFullWindow, но они создаются в её же
; макросе, а тот вставляется рядом с объявлением страницы — в нашей точке
; их ещё нет. Поэтому делаем то же сами и своими именами.
; Шапку MUI2 прячем, а свой экран растягиваем на всё окно.
;
; Это макросы, а не функции: деинсталлятор видит макросы, но не видит
; обычных функций установщика — а свой экран удаления нужен там же.
!macro MP_HideMuiHeader
  ShowWindow $mui.Branding.Background ${SW_HIDE}
  ShowWindow $mui.Branding.Text ${SW_HIDE}
  ShowWindow $mui.Header.Text ${SW_HIDE}
  ShowWindow $mui.Header.SubText ${SW_HIDE}
  ShowWindow $mui.Header.Image ${SW_HIDE}
  ShowWindow $mui.Line.Standard ${SW_HIDE}
  ShowWindow $mui.Line.FullWindow ${SW_NORMAL}
!macroend

; Возвращаем шапку на место: в углу — название вместо «Nullsoft Install
; System», вторая надпись ядра NSIS прячется совсем.
!macro MP_RestoreMuiHeader
  ShowWindow $mui.Branding.Background ${SW_HIDE}
  SendMessage $mui.Branding.Text ${WM_SETTEXT} 0 "STR:$(mpBrand)"
  ShowWindow $mui.Branding.Text ${SW_NORMAL}
  ShowWindow $mui.Header.Text ${SW_NORMAL}
  ShowWindow $mui.Header.SubText ${SW_NORMAL}
  ShowWindow $mui.Header.Image ${SW_NORMAL}
  ShowWindow $mui.Line.Standard ${SW_NORMAL}
  ShowWindow $mui.Line.FullWindow ${SW_HIDE}
!macroend

; Надпись на кнопке мастера.
;
; У MUI2 надписи на кнопках живут в ресурсе modern.exe по-английски, а строк
; Next/Back/Cancel в NSIS нет вовсе — переводим кнопки сами.
;
; Префикс "STR:" обязателен: без него NSIS отправит в lParam число, и
; надпись на кнопке сотрётся.
!macro MP_SetButtonText handle text
  SendMessage ${handle} ${WM_SETTEXT} 0 "STR:${text}"
!macroend

Function MarinPdfLoadFullWindow
  !insertmacro MP_HideMuiHeader
FunctionEnd

Function MarinPdfUnloadFullWindow
  !insertmacro MP_RestoreMuiHeader
FunctionEnd

; Строка этапа на странице установки.
;
; Страницу установки рисует MUI2, и внутренний диалог ей принадлежит. Но
; штатная надпись MUI2 показывает имя распаковываемого файла, а по
; спецификации строка статуса одна и должна называть этап. Поэтому мы
; прячем штатную надпись и кнопку «Детали», а вместо них рисуем свою.
;
; Ручек у MUI2 нам не достать: переменные $mui.InstFilesPage* MUI2
; объявляет при вставке страницы, а наш файл подключается раньше. Поэтому
; внутренний диалог ищем сами — он ребёнок окна мастера.
;
; Первый вызов создаёт надпись, дальше — меняет её текст.
!macro MARINPDF_STAGE text
  StrCpy $MP_STAGE_TEXT "${text}"
  ; Этап пишем и в лог установки: по нему видно, на чём установка встала,
  ; если что-то пошло не так.
  DetailPrint "$MP_STAGE_TEXT"
  Call MarinPdfStage
!macroend

; Показ страницы установки: оформляем её под себя.
;
; Колбэк MUI2 вызывает после того, как нашла внутренний диалог. Мы делаем
; то же: прячем штатную надпись и кнопку «Детали», рисуем свою строку
; этапа и приводим шапку в вид.
Function MarinPdfInstallShow
  ; Шапка: заголовок — о чём идёт установка. Подзаголовок MUI2 убираем:
  ; состояние говорит строка этапа, а не подпись под заголовком.
  SendMessage $mui.Header.Text ${WM_SETTEXT} 0 "STR:$(mpInstalling)"
  ShowWindow $mui.Header.SubText ${SW_HIDE}
  ; Картинки в шапке у нас нет (см. installer.nsi), а без неё MUI2 рисует на
  ; её месте свою эмблему — она тут лишняя.
  ShowWindow $mui.Header.Image ${SW_HIDE}

  ; Шрифт заголовка и кнопок — наш: MUI2 рисует их системным шрифтом.
  !insertmacro MP_ApplyChromeFonts

  ; Внутренний диалог и его элементы.
  Call MarinPdfStageDialog
  ${If} $MP_STAGE_DLG = ""
    Return
  ${EndIf}

  ; Штатная надпись MUI2 (в ней имя файла) и кнопка «Детали» нам не
  ; нужны: строка статуса одна, и она называет этап, а не файл.
  GetDlgItem $0 $MP_STAGE_DLG 1006
  ShowWindow $0 ${SW_HIDE}
  GetDlgItem $0 $MP_STAGE_DLG 1027
  ShowWindow $0 ${SW_HIDE}

  ; Кнопки мастера на этой странице — штатные, и текст в них — язык системы:
  ; «Далее», «Отмена». Установщик двуязычный, и на английской установке
  ; кнопки остались бы русскими. Переводим своими строками.
  !insertmacro MP_SetButtonText $mui.Button.Next $(mpNextButton)
  !insertmacro MP_SetButtonText $mui.Button.Back $(mpBackButton)
  !insertmacro MP_SetButtonText $mui.Button.Cancel $(mpCancelButton)

  ; Строку этапа заводим до начала установки: тогда первая прорисовка уже
  ; будет с текстом, и рядом с полосой прогресса сразу стоит название этапа.
  StrCpy $MP_STAGE_TEXT "$(mpStageCheck)"
  Call MarinPdfStageCreate
FunctionEnd

; Показ страницы лицензии: в шапке своя эмблема MUI2 не нужна — картинки у
; нас нет (см. installer.nsi), а без неё MUI2 рисует на её месте свою.
;
; Ручек на всякий случай проверяем: пустая ручка обрывает установщик.
Function MarinPdfLicenseShow
  ${If} $mui.Header.Image != ""
    ShowWindow $mui.Header.Image ${SW_HIDE}
  ${EndIf}
FunctionEnd

; Показать или обновить строку этапа.
Function MarinPdfStage
  Call MarinPdfStageDialog
  ${If} $MP_STAGE_DLG = ""
    Return
  ${EndIf}

  ; Штатная надпись MUI2 (в ней имя файла) и кнопка «Детали» нам не
  ; нужны. Прячем на каждом этапе: NSIS возвращает их на место, когда
  ; доходит до распаковки.
  GetDlgItem $0 $MP_STAGE_DLG 1006
  ShowWindow $0 ${SW_HIDE}
  GetDlgItem $0 $MP_STAGE_DLG 1027
  ShowWindow $0 ${SW_HIDE}

  ${If} $MP_STAGE_LABEL = ""
    Call MarinPdfStageCreate
  ${Else}
    SendMessage $MP_STAGE_LABEL ${WM_SETTEXT} 0 "STR:$MP_STAGE_TEXT"
  ${EndIf}
FunctionEnd

; Внутренний диалог MUI2.
;
; MUI2 ищет его один раз, при показе страницы, и иногда не находит: диалог
; создаётся modern.exe с задержкой. Мы ищем сами и ждём — иначе строка этапа
; то появляется, то нет.
Function MarinPdfStageDialog
  ${If} $MP_STAGE_DLG != ""
    Return
  ${EndIf}

  StrCpy $1 0
  stage_dialog_loop:
    FindWindow $0 "#32770" "" $HWNDPARENT
    ; FindWindow оставляет пустую строку, а не 0, — проверяем оба.
    ${If} $0 != ""
    ${AndIf} $0 != 0
      StrCpy $MP_STAGE_DLG $0
      Return
    ${EndIf}
    IntOp $1 $1 + 1
    ${If} $1 > 20
      Return
    ${EndIf}
    Sleep 50
    Goto stage_dialog_loop
FunctionEnd

; Своя надпись — на месте штатной.
;
; Положение берём у штатной надписи: наша строка встаёт ровно туда же, куда
; вставала прежняя, и вёрстка не едет. Координаты читаем через
; System-плагин: он умеет отдавать содержимое структуры.
Function MarinPdfStageCreate
  ; Штатная надпись — по ней и меряем.
  GetDlgItem $1 $MP_STAGE_DLG 1006
  ${If} $1 = ""
    Return
  ${EndIf}

  ; Прямоугольник штатной надписи: левый край, верх, правый край, низ.
  StrCpy $0 " "
  System::Call 'user32::GetWindowRect(i r1, @ r0)'
  System::Call '*$0(i.r2,i.r3,i.r4,i.r5)'

  ; Размер — свой у надписи, а не выдуманный: масштаб экрана может быть
  ; любым, и наш размер должен совпасть с прежним.
  IntOp $4 $4 - $2
  IntOp $5 $5 - $3

  ; Прямоугольник внутреннего диалога: от него считаем смещение надписи.
  StrCpy $6 $MP_STAGE_DLG
  StrCpy $0 " "
  System::Call 'user32::GetWindowRect(i r6, @ r0)'
  System::Call '*$0(i.r7,i.r8,i.r9,i.r6)'
  IntOp $2 $2 - $7
  IntOp $3 $3 - $8

  ; Наша надпись — тот же класс и тот же размер, что у штатной.
  ;
  ; Создаём скрытой, текст задаём после: иначе первая прорисовка успевает
  ; пройти по пустой надписи, и следующей может не быть — строка остаётся
  ; пустой до конца установки.
  StrCpy $6 $MP_STAGE_DLG
  System::Call 'user32::CreateWindowExW(i 0, w "Static", w "", i 0x40000000, i r2, i r3, i r4, i r5, p r6, i 0, i 0, i 0) i .s'
  Pop $0

  ; Шрифт у надписи — наш: системный рядом с нашими экранами выглядел
  ; как чужой.
  ;
  ; Шрифт штатной надписи перенести нельзя: она живёт в другом процессе
  ; (modern.exe), и переданный оттуда шрифт надпись не рисует — строка
  ; выходит пустой. Свой handle живёт в нашем процессе, и надпись его
  ; рисует.
  SendMessage $0 ${WM_SETTEXT} 0 "STR:$MP_STAGE_TEXT"
  SendMessage $0 ${WM_SETFONT} $MP_FontUI 0
  ShowWindow $0 ${SW_NORMAL}

  StrCpy $MP_STAGE_LABEL $0
FunctionEnd

; --- Страницы -------------------------------------------------------------

; Экран приветствия.
!macro MARINPDF_WELCOME_PAGE
  PageEx custom
    PageCallbacks MarinPdfWelcomeCreate MarinPdfWelcomeLeave
  PageExEnd
!macroend

; Экран «Готово».
!macro MARINPDF_FINISH_PAGE
  PageEx custom
    PageCallbacks MarinPdfFinishCreate MarinPdfFinishLeave
  PageExEnd
!macroend

; Экран удаления -----------------------------------------------------------
;
; Штатная страница MUI2 («Remove the application») не говорит о том, что
; именно исчезнет, и выглядит как чужой мастер. Свой экран — такой же, как
; первый экран установщика: панель с логотипом слева, текст справа.
;
; Состояние галочки «удалить мои настройки» объявлено здесь: шаблон читает
; его в секции удаления, а объявить переменную в шаблоне нельзя — наш файл
; подключается раньше и переменной не видит.
Var DeleteAppDataCheckboxState
Var MP_CB_DELETEAPPDATA

!macro MARINPDF_UNINSTALL_PAGE
  ; Свою страницу деинсталлятора объявляем командой UninstPage — так она и
  ; описана в справке NSIS: своя функция создания и своя функция ухода.
  ;
  ; Второй способ — PageEx с префиксом un. — тоже работает (MUI2 так объявляет
  ; свои страницы деинсталлятора: Contrib\Modern UI 2\Pages\InstallFiles.nsh).
  ; Мы держимся первого: он короче и не путается с макросами MUI2.
  UninstPage custom un.MarinPdfUninstallCreate un.MarinPdfUninstallLeave
!macroend

; --- Вспомогательное ------------------------------------------------------

; Надпись с заданными цветами.
;
; Подложку задаём явно, а не «прозрачной»: прозрачная надпись в Windows
; затирает соседние элементы, и поверх картинки появляется серый прямоугольник.
;
; Шрифт макрос не ставит: handle шрифта появляется только во время работы
; (CreateFont в функции страницы), а макрос раскрывается при сборке, и NSIS
; ругается «unknown variable/constant». Поэтому шрифт задают вызовы
; SendMessage рядом с созданием надписи — там переменная уже живая.
!macro MP_Label ctl x y w h text color bg
  ${NSD_CreateLabel} ${x} ${y} ${w} ${h} "${text}"
  Pop ${ctl}
  SetCtlColors ${ctl} "${color}" "${bg}"
!macroend

; Панель с логотипом и названием — общая часть своих экранов.
!macro MP_DrawSidebar
  ; У контрола SS_BITMAP в тексте ждёт handle картинки, а не путь к файлу:
  ; путь передаём отдельно, иначе останется пустой серый прямоугольник.
  ${NSD_CreateBitmap} 0 0 ${MP_SIDE_W} ${MP_PAGE_H} ""
  Pop $0
  ${NSD_SetStretchedBitmap} $0 "$PLUGINSDIR\mp-sidebar.bmp" $1
!macroend

; Подпись в углу окна: у MUI2 своя надпись (mui.Branding.Text), у ядра NSIS —
; вторая (mui.Branding.Background). Обе про NSIS, обе лишние.
Function MarinPdfSetBranding
  ShowWindow $mui.Branding.Background ${SW_HIDE}
  SendMessage $mui.Branding.Text ${WM_SETTEXT} 0 "STR:$(mpBrand)"
  ShowWindow $mui.Branding.Text ${SW_NORMAL}
FunctionEnd

; Экран приветствия --------------------------------------------------------

Function MarinPdfWelcomeCreate
  ; В тихом режиме (запуск с ключом) экран пропускают: ставить должны
  ; без вопросов.
  ${If} $PassiveMode = 1
    Abort
  ${EndIf}

  InitPluginsDir
  File "/oname=$PLUGINSDIR\mp-sidebar.bmp" "${SIDEBARIMAGE}"

  !insertmacro MP_CreateFonts

  nsDialogs::Create 1044
  Pop $0
  ${If} $(^RTL) = 1
    nsDialogs::SetRTL $(^RTL)
  ${EndIf}
  SetCtlColors $0 "" "${MP_BG}"

  !insertmacro MP_DrawSidebar

  ; Кнопки мастера MUI2 в системной локализации — «Next», «Back», «Cancel».
  ; Переводим: у русской установки английские кнопки выглядят чужеродно.
  !insertmacro MP_SetButtonText $mui.Button.Next $(mpNextButton)
  !insertmacro MP_SetButtonText $mui.Button.Back $(mpBackButton)
  !insertmacro MP_SetButtonText $mui.Button.Cancel $(mpCancelButton)

  ; Кнопки мастера рисует ядро NSIS — системным шрифтом.
  !insertmacro MP_ApplyChromeFonts

  ; Что уже стоит на машине: от этого зависит заголовок и надпись на кнопке.
  ; Режимы: 0 — обычная установка, 1 — обновление, 2 — переустановка.
  StrCpy $MP_INSTALL_MODE 0
  StrCpy $MP_OLD_VERSION ""
  ReadRegStr $R9 SHCTX "${UNINSTKEY}" "DisplayVersion"
  ${If} $R9 != ""
    StrCpy $MP_OLD_VERSION $R9
    nsis_tauri_utils::SemverCompare "${VERSION}" $R9
    Pop $R8
    ${If} $R8 = 1
      StrCpy $MP_INSTALL_MODE 1
    ${ElseIf} $R8 = 0
      StrCpy $MP_INSTALL_MODE 2
    ${EndIf}
  ${EndIf}

  ; Заголовок: в режиме обновления — «Обновление marinPDF 0.1.2 → 0.1.3».
  ${If} $MP_INSTALL_MODE = 1
    !insertmacro MP_Label $1 ${MP_TEXT_X} 20 303 24 "$(mpUpdateTitle) $MP_OLD_VERSION $(mpArrow) ${VERSION}" "${MP_TEXT}" "${MP_BG}"
    !insertmacro MP_SetButtonText $mui.Button.Next $(mpUpdateButton)
  ${ElseIf} $MP_INSTALL_MODE = 2
    !insertmacro MP_Label $1 ${MP_TEXT_X} 20 303 24 "$(mpReinstallTitle) ${VERSION}" "${MP_TEXT}" "${MP_BG}"
    !insertmacro MP_SetButtonText $mui.Button.Next $(mpReinstallButton)
  ${Else}
    !insertmacro MP_Label $1 ${MP_TEXT_X} 20 303 24 "${PRODUCTNAME} ${VERSION}" "${MP_TEXT}" "${MP_BG}"
    !insertmacro MP_SetButtonText $mui.Button.Next $(mpInstallButton)
  ${EndIf}
  SendMessage $1 ${WM_SETFONT} $MP_FontTitle 0

  ; О чём программа — одной строкой. Надпись переносится сама, поэтому
  ; места на две строки хватает, а кегль можно взять нормальный.
  !insertmacro MP_Label $2 ${MP_TEXT_X} 46 303 36 "$(mpEssence)" "${MP_MUTED}" "${MP_BG}"
  SendMessage $2 ${WM_SETFONT} $MP_FontUI 0

  ; Галочки: что поставить. Отдельных экранов под каждую настройку нет —
  ; всё на одном.
  ${NSD_CreateCheckBox} ${MP_TEXT_X} 86 303 20 "$(mpOptShellext)" $MP_FontUI
  Pop $3
  StrCpy $MP_CB_SHELLEXT $3
  SendMessage $3 ${WM_SETFONT} $MP_FontUI 0
  SetCtlColors $3 "" "${MP_BG}"
  ${NSD_Check} $3

  !insertmacro MP_Label $4 186 107 287 16 "$(mpOptShellextHint)" "${MP_MUTED}" "${MP_BG}"
  SendMessage $4 ${WM_SETFONT} $MP_FontPath 0

  ${NSD_CreateCheckBox} ${MP_TEXT_X} 127 303 20 "$(mpOptDesktop)" $MP_FontUI
  Pop $5
  StrCpy $MP_CB_DESKTOP $5
  SendMessage $5 ${WM_SETFONT} $MP_FontUI 0
  SetCtlColors $5 "" "${MP_BG}"
  ${NSD_Check} $5

  ${NSD_CreateCheckBox} ${MP_TEXT_X} 151 303 20 "$(mpOptDefaultPdf)" $MP_FontUI
  Pop $6
  StrCpy $MP_CB_DEFAULTPDF $6
  SendMessage $6 ${WM_SETFONT} $MP_FontUI 0
  SetCtlColors $6 "" "${MP_BG}"

  ; Папка установки — прямо здесь: отдельного экрана выбора пути нет.
  StrCpy $MP_PATH "$INSTDIR"

  !insertmacro MP_Label $7 ${MP_TEXT_X} 181 200 16 "$(mpPathLabel)" "${MP_MUTED}" "${MP_BG}"
  SendMessage $7 ${WM_SETFONT} $MP_FontPath 0

  !insertmacro MP_Label $8 ${MP_TEXT_X} 199 303 18 "$MP_PATH" "${MP_TEXT}" "${MP_BG}"
  StrCpy $MP_PATH_LABEL $8
  SendMessage $8 ${WM_SETFONT} $MP_FontPath 0

  ; Кнопка «Изменить…» открывает окно выбора папки (nsDialogs). Ставим её на
  ; строку подписи, а не на строку пути: длинный путь занимал всю ширину и
  ; обрезался, а кнопка стояла поверх него.
  ${NSD_CreateButton} 386 175 88 24 "$(mpPathChange)"
  Pop $9
  SendMessage $9 ${WM_SETFONT} $MP_FontUI 0
  ${NSD_OnClick} $9 MarinPdfChooseFolder

  ; Подпись внизу: под чьим именем ставится программа.
  !insertmacro MP_Label $R9 ${MP_TEXT_X} 228 303 16 "$(mpCopyright)" "${MP_MUTED}" "${MP_BG}"
  SendMessage $R9 ${WM_SETFONT} $MP_FontPath 0

  ; Шапку MUI2 прячем — своя.
  Call MarinPdfLoadFullWindow
  nsDialogs::Show
  Call MarinPdfUnloadFullWindow

  ; Надпись в углу окна — наш бренд вместо NSIS.
  Call MarinPdfSetBranding
FunctionEnd

Function MarinPdfWelcomeLeave
  ; Галочки первого экрана — в установку.
  ${NSD_GetState} $MP_CB_SHELLEXT $0
  ${If} $0 = ${BST_CHECKED}
    StrCpy $MP_SHELLEXT 1
  ${Else}
    StrCpy $MP_SHELLEXT 0
  ${EndIf}

  ${NSD_GetState} $MP_CB_DESKTOP $0
  ${If} $0 = ${BST_CHECKED}
    StrCpy $MP_DESKTOP 1
  ${Else}
    StrCpy $MP_DESKTOP 0
  ${EndIf}

  ${NSD_GetState} $MP_CB_DEFAULTPDF $0
  ${If} $0 = ${BST_CHECKED}
    StrCpy $MP_DEFAULTPDF 1
  ${Else}
    StrCpy $MP_DEFAULTPDF 0
  ${EndIf}

  ; Папка, выбранная на первом экране, — это и есть папка установки.
  StrCpy $INSTDIR "$MP_PATH"

  ; Папка должна быть доступна для записи: иначе установка упадёт в
  ; середине, когда файлы уже начали распаковывать.
  ;
  ; Папки может ещё не быть — её создаст установщик. Создаём заранее: так
  ; сразу видно, что запись невозможна, и человек узнаёт об этом сейчас,
  ; а не на середине распаковки.
  ClearErrors
  CreateDirectory "$MP_PATH"
  ${If} ${Errors}
    ClearErrors
    MessageBox MB_ICONEXCLAMATION|MB_OK "$(mpPathNotWritable)"
    Abort
  ${EndIf}
  ClearErrors
  FileOpen $0 "$MP_PATH\.marinpdf-test" "w"
  ${If} ${Errors}
    ClearErrors
    MessageBox MB_ICONEXCLAMATION|MB_OK "$(mpPathNotWritable)"
    Abort
  ${EndIf}
  FileClose $0
  Delete "$MP_PATH\.marinpdf-test"
FunctionEnd

; Экран «Готово» ------------------------------------------------------------

Function MarinPdfFinishCreate
  ; В пассивном режиме экран пропускают: установка идёт без вопросов.
  ${If} $PassiveMode = 1
    Abort
  ${EndIf}

  InitPluginsDir
  File "/oname=$PLUGINSDIR\mp-sidebar.bmp" "${SIDEBARIMAGE}"

  !insertmacro MP_CreateFonts

  nsDialogs::Create 1044
  Pop $0
  ${If} $(^RTL) = 1
    nsDialogs::SetRTL $(^RTL)
  ${EndIf}
  SetCtlColors $0 "" "${MP_BG}"

  !insertmacro MP_DrawSidebar

  !insertmacro MP_Label $1 ${MP_TEXT_X} 36 303 26 "$(mpFinishTitle)" "${MP_TEXT}" "${MP_BG}"
  SendMessage $1 ${WM_SETFONT} $MP_FontTitle 0
  !insertmacro MP_Label $2 ${MP_TEXT_X} 70 303 40 "$(mpFinishText)" "${MP_MUTED}" "${MP_BG}"
  SendMessage $2 ${WM_SETFONT} $MP_FontUI 0

  ; Запустить программу после установки.
  ; Подложку флажков задаём явно: системная кнопочная серая, и на белом
  ; экране флажок выглядит чужеродной полосой.
  ${NSD_CreateCheckBox} ${MP_TEXT_X} 126 303 20 "$(mpRunAfter)" $MP_FontUI
  Pop $3
  StrCpy $MP_CB_RUNAFTER $3
  SendMessage $3 ${WM_SETFONT} $MP_FontUI 0
  SetCtlColors $3 "" "${MP_BG}"
  ${NSD_Check} $3

  ; Кнопка «Готово» вместо «Далее», назад и отмена тут не нужны.
  !insertmacro MP_SetButtonText $mui.Button.Next $(mpFinishButton)
  ShowWindow $mui.Button.Back ${SW_HIDE}
  ShowWindow $mui.Button.Cancel ${SW_HIDE}

  ; Кнопки мастера рисует ядро NSIS — системным шрифтом.
  !insertmacro MP_ApplyChromeFonts

  Call MarinPdfLoadFullWindow
  nsDialogs::Show
  Call MarinPdfUnloadFullWindow
FunctionEnd

; Галочки читаем здесь же: функции шаблона объявлены ниже нашего файла,
; вызвать их отсюда нельзя, а ждать их — тоже. Поэтому запуск программы и
; ярлык делаем сами — ровно теми же командами, что делает шаблон.
Function MarinPdfFinishLeave
  ${NSD_GetState} $MP_CB_RUNAFTER $0
  ${If} $0 = ${BST_CHECKED}
    StrCpy $MP_RUN_AFTER 1
  ${EndIf}

  ${If} $MP_RUN_AFTER = 1
    nsis_tauri_utils::RunAsUser "$INSTDIR\${MAINBINARYNAME}.exe" ""
  ${EndIf}

  ; Если человек просил сделать marinPDF просмотрщиком PDF по умолчанию,
  ; открываем системные «Приложения по умолчанию»: Windows не даёт
  ; программам менять выбор молча — это её защита, и обойти её нельзя.
  ${If} $MP_DEFAULTPDF = 1
    ExecShell "open" "ms-settings:defaultapps?registeredAppUser=${PRODUCTNAME}"
  ${EndIf}
FunctionEnd

; Выбор папки прямо на первом экране.
;
; Окно выбора папки — nsDialogs::SelectFolderDialog: возвращает выбранный
; путь, а при отмене или ошибке — «error».
Function MarinPdfChooseFolder
  nsDialogs::SelectFolderDialog "$(mpPathBrowseTitle)" "$MP_PATH"
  Pop $0
  ${If} $0 = "error"
    Return
  ${EndIf}
  ${If} $0 = ""
    Return
  ${EndIf}
  StrCpy $MP_PATH $0
  SendMessage $MP_PATH_LABEL ${WM_SETTEXT} 0 "STR:$MP_PATH"
FunctionEnd

; Экран удаления: создание.
Function un.MarinPdfUninstallCreate
  ; Экран пропускают там, где спрашивать нечего:
  ;
  ; * тихий режим (ключ /S) — NSIS сам, удалять молча;
  ; * пассивный режим (ключ /P) — Tauri's обновление;
  ; * обновление (ключ /UPDATE) — человек уже ответил на странице
  ;   установщика, второй раз спрашивать незачем.
  ${If} ${Silent}
    Abort
  ${EndIf}
  ${If} $PassiveMode = 1
    Abort
  ${EndIf}
  ${If} $UpdateMode = 1
    Abort
  ${EndIf}

  InitPluginsDir
  File "/oname=$PLUGINSDIR\mp-sidebar.bmp" "${SIDEBARIMAGE}"

  !insertmacro MP_CreateFonts

  nsDialogs::Create 1044
  Pop $0
  ${If} $(^RTL) = 1
    nsDialogs::SetRTL $(^RTL)
  ${EndIf}
  SetCtlColors $0 "" "${MP_BG}"

  !insertmacro MP_DrawSidebar

  ; Кнопки мастера MUI2 в системной локализации — переводим и здесь.
  !insertmacro MP_SetButtonText $mui.Button.Next $(mpUninstallButton)
  !insertmacro MP_SetButtonText $mui.Button.Cancel $(mpCancelButton)

  ; Кнопки мастера рисует ядро NSIS — системным шрифтом.
  !insertmacro MP_ApplyChromeFonts

  !insertmacro MP_Label $1 ${MP_TEXT_X} 16 303 26 "$(mpUninstallTitle)" "${MP_TEXT}" "${MP_BG}"
  SendMessage $1 ${WM_SETFONT} $MP_FontTitle 0
  !insertmacro MP_Label $2 ${MP_TEXT_X} 46 303 36 "$(mpUninstallTop)" "${MP_MUTED}" "${MP_BG}"
  SendMessage $2 ${WM_SETFONT} $MP_FontUI 0

  !insertmacro MP_Label $3 ${MP_TEXT_X} 92 303 16 "$(mpUninstallWhere)" "${MP_MUTED}" "${MP_BG}"
  SendMessage $3 ${WM_SETFONT} $MP_FontPath 0
  !insertmacro MP_Label $4 ${MP_TEXT_X} 110 303 18 "$INSTDIR" "${MP_TEXT}" "${MP_BG}"
  SendMessage $4 ${WM_SETFONT} $MP_FontPath 0

  ; Галочка «удалить мои настройки»: её состояние читает секция удаления.
  ;
  ; Текст в галочке не переносится: флажок Windows однострочный, и длинный
  ; текст просто обрезается. Поэтому короткая галочка и подсказка под ней —
  ; так же, как на первом экране.
  ${NSD_CreateCheckBox} ${MP_TEXT_X} 140 303 20 "$(deleteAppData)" $MP_FontUI
  Pop $5
  StrCpy $MP_CB_DELETEAPPDATA $5
  SendMessage $5 ${WM_SETFONT} $MP_FontUI 0
  SetCtlColors $5 "" "${MP_BG}"
  ${NSD_Check} $5

  !insertmacro MP_Label $6 186 162 287 16 "$(mpDeleteAppDataHint)" "${MP_MUTED}" "${MP_BG}"
  SendMessage $6 ${WM_SETFONT} $MP_FontPath 0

  !insertmacro MP_Label $7 ${MP_TEXT_X} 228 303 16 "$(mpCopyright)" "${MP_MUTED}" "${MP_BG}"
  SendMessage $7 ${WM_SETFONT} $MP_FontPath 0

  ; Шапку MUI2 прячем — свой экран занимает всю страницу.
  !insertmacro MP_HideMuiHeader

  nsDialogs::Show

  !insertmacro MP_RestoreMuiHeader
FunctionEnd

; Экран удаления: уход со страницы.
;
; Галочку читаем здесь: секция удаления в шаблоне смотрит на состояние
; переменной, а сама галочка живёт на нашем экране.
Function un.MarinPdfUninstallLeave
  ${NSD_GetState} $MP_CB_DELETEAPPDATA $0
  ${If} $0 = ${BST_CHECKED}
    StrCpy $DeleteAppDataCheckboxState 1
  ${Else}
    StrCpy $DeleteAppDataCheckboxState 0
  ${EndIf}
FunctionEnd

; --- Страницы прежней версии и её снятия -----------------------------------

; Страница «уже установлено» ------------------------------------------------
;
; Штатная страница Tauri's — серая, шрифтом ядра NSIS, и рядом с нашими
; экранами она выглядит как чужой мастер. Рисуем свою: та же панель с
; логотипом, что и на первом экране, и наш шрифт.
;
; Логику (поиск прежней установки, сравнение версий, переход с установки
; WiX) взяли у шаблона Tauri's — она верная, а экран у нас свой. Страница
; живёт здесь, а не в шаблоне, по двум причинам: шаблон Tauri — его файл
; (у нас своя копия), и макет установщика проверяет страницу, не собирая
; Rust; для этого страница должна быть в общем файле.
Var ReinstallPageCheck
Var MP_VER_CMP
Var MP_ALREADY_LINE

!macro MARINPDF_REINSTALL_PAGE
  PageEx custom
    PageCallbacks MarinPdfReinstallCreate MarinPdfReinstallLeave
  PageExEnd
!macroend

; Прежняя установка WiX: у неё свой деинсталлятор (MSI), и его надо снять.
;
; Шаблон ищет по имени и издателю: ключ с тем же именем, но поставленный
; не нашим установщиком, человек всё равно увидит вопрос об удалении и
; сможет отказаться.
Function MarinPdfFindWixInstall
  StrCpy $R6 ""
  StrCpy $0 0
  wix_loop:
    EnumRegKey $1 HKLM "SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall" $0
    StrCmp $1 "" wix_loop_done ; Exit loop if there is no more keys to loop on
    IntOp $0 $0 + 1
    ReadRegStr $R0 HKLM "SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\$1" "DisplayName"
    ReadRegStr $R1 HKLM "SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\$1" "Publisher"
    StrCmp "$R0$R1" "${PRODUCTNAME}${MANUFACTURER}" 0 wix_loop
    ReadRegStr $R0 HKLM "SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\$1" "UninstallString"
    ${StrCase} $R1 $R0 "L"
    ${StrLoc} $R0 $R1 "msiexec" ">"
    StrCmp $R0 0 0 wix_loop_done
    StrCpy $R6 "SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\$1"
  wix_loop_done:
FunctionEnd

; Страница «уже установлено»: создание.
Function MarinPdfReinstallCreate
  ; Прежняя установка WiX — её надо снять своей.
  Call MarinPdfFindWixInstall
  ${If} $R6 != ""
    StrCpy $WixMode 1
    Goto compare_version
  ${EndIf}

  ; Прежней установки нет — страница не нужна.
  ReadRegStr $R0 SHCTX "${UNINSTKEY}" ""
  ReadRegStr $R1 SHCTX "${UNINSTKEY}" "UninstallString"
  ${IfThen} "$R0$R1" == "" ${|} Abort ${|}

  ; Сравниваем версии: от ответа зависит, что мы предлагаем.
  compare_version:
  StrCpy $R4 "$(older)"
  ${If} $WixMode = 1
    ReadRegStr $R0 HKLM "$R6" "DisplayVersion"
  ${Else}
    ReadRegStr $R0 SHCTX "${UNINSTKEY}" "DisplayVersion"
  ${EndIf}
  ${IfThen} $R0 == "" ${|} StrCpy $R4 "$(unknown)" ${|}

  ; Версия, которая стоит на машине: она понадобится на экране удаления.
  StrCpy $MP_OLD_VER $R0

  nsis_tauri_utils::SemverCompare "${VERSION}" $R0
  Pop $R0

  ; Результат сравнения читает страница ухода — сохраняем: рисование
  ; экрана затирает регистры.
  StrCpy $MP_VER_CMP $R0

  ; Что предлагаем: снять прежнюю версию или оставить её.
  ${If} $R0 = 0
    StrCpy $R2 "$(mpReinstallOver)"
    StrCpy $R3 "$(uninstallApp)"
  ${ElseIf} $R0 = 1
    StrCpy $R2 "$(uninstallBeforeInstalling)"
    StrCpy $R3 "$(dontUninstall)"
  ${ElseIf} $R0 = -1
    StrCpy $R2 "$(uninstallBeforeInstalling)"
    !if "${ALLOWDOWNGRADES}" == "true"
      StrCpy $R3 "$(dontUninstall)"
    !else
      StrCpy $R3 "$(dontUninstallDowngrade)"
    !endif
  ${Else}
    Abort
  ${EndIf}

  ; В тихом режиме страницы нет: решение принимаем без вопросов.
  ${If} $PassiveMode = 1
    Call MarinPdfReinstallLeave
  ${Else}
    !insertmacro MP_CreateFonts

    ; Про прежнюю версию — одной строкой, с номером версии.
    nsis_tauri_utils::StrReplace "$(mpAlreadyLine)" "{version}" "$MP_OLD_VER"
    Pop $MP_ALREADY_LINE

    nsDialogs::Create 1044
    Pop $4
    ${IfThen} $(^RTL) = 1 ${|} nsDialogs::SetRTL $(^RTL) ${|}
    SetCtlColors $4 "" "${MP_BG}"

    !insertmacro MP_DrawSidebar

    !insertmacro MP_SetButtonText $mui.Button.Next $(mpNextButton)
    !insertmacro MP_SetButtonText $mui.Button.Back $(mpBackButton)
    !insertmacro MP_SetButtonText $mui.Button.Cancel $(mpCancelButton)

    ; Кнопки мастера рисует ядро NSIS — системным шрифтом.
    !insertmacro MP_ApplyChromeFonts

    !insertmacro MP_Label $5 ${MP_TEXT_X} 16 303 26 "$(mpAlreadyTitle)" "${MP_TEXT}" "${MP_BG}"
    SendMessage $5 ${WM_SETFONT} $MP_FontTitle 0
    !insertmacro MP_Label $6 ${MP_TEXT_X} 46 303 40 "$MP_ALREADY_LINE" "${MP_MUTED}" "${MP_BG}"
    SendMessage $6 ${WM_SETFONT} $MP_FontUI 0

    ; Радиокнопки: их состояние читает страница ухода.
    ${NSD_CreateRadioButton} ${MP_TEXT_X} 100 303 12 $R2
    Pop $R2
    SendMessage $R2 ${WM_SETFONT} $MP_FontUI 0
    SetCtlColors $R2 "" "${MP_BG}"
    ${NSD_OnClick} $R2 MarinPdfReinstallUpdateSelection

    ${NSD_CreateRadioButton} ${MP_TEXT_X} 126 303 12 $R3
    Pop $R3
    SendMessage $R3 ${WM_SETFONT} $MP_FontUI 0
    SetCtlColors $R3 "" "${MP_BG}"
    !if "${ALLOWDOWNGRADES}" == "false"
      ${IfThen} $MP_VER_CMP = -1 ${|} EnableWindow $R3 0 ${|}
    !endif
    ${NSD_OnClick} $R3 MarinPdfReinstallUpdateSelection

    ; Помеченная кнопка — та, что была выбрана в прошлый раз.
    ${If} $ReinstallPageCheck <> 2
      SendMessage $R2 ${BM_SETCHECK} ${BST_CHECKED} 0
    ${Else}
      SendMessage $R3 ${BM_SETCHECK} ${BST_CHECKED} 0
    ${EndIf}

    !insertmacro MP_Label $7 ${MP_TEXT_X} 228 303 16 "$(mpCopyright)" "${MP_MUTED}" "${MP_BG}"
    SendMessage $7 ${WM_SETFONT} $MP_FontPath 0

    ; Шапку MUI2 прячем — свой экран занимает всю страницу.
    Call MarinPdfLoadFullWindow
    nsDialogs::Show
    Call MarinPdfUnloadFullWindow
  ${EndIf}
FunctionEnd

; Отметка на радиокнопке: какую выбрали.
Function MarinPdfReinstallUpdateSelection
  ${NSD_GetState} $R2 $R1
  ${If} $R1 == ${BST_CHECKED}
    StrCpy $ReinstallPageCheck 1
  ${Else}
    StrCpy $ReinstallPageCheck 2
  ${EndIf}
FunctionEnd

; Страница «уже установлено»: уход со страницы.
Function MarinPdfReinstallLeave
  ; Установка WiX: снимаем её деинсталлятором MSI.
  ${If} $WixMode = 1
    Goto reinst_uninstall
  ${EndIf}

  ; В режиме обновления ставим поверх: снятием занимается обновлятор.
  ${If} $UpdateMode = 1
    Goto reinst_done
  ${EndIf}

  ; В тихом режиме спрашивать некого: снимаем прежнюю версию.
  ${If} $PassiveMode = 1
    Goto reinst_uninstall
  ${EndIf}

  ${NSD_GetState} $R2 $R1

  ; $MP_VER_CMP: 0 — та же версия, 1 — обновление, -1 — откат.
  ; $R1: 1 — выбрали первый пункт, 0 — второй.
  ${If} $MP_VER_CMP = 0
    ${If} $R1 = 1
      Goto reinst_done
    ${Else}
      Goto reinst_uninstall
    ${EndIf}
  ${ElseIf} $MP_VER_CMP = 1
    ${If} $R1 = 1
      Goto reinst_uninstall
    ${Else}
      Goto reinst_done
    ${EndIf}
  ${ElseIf} $MP_VER_CMP = -1
    ${If} $R1 = 1
      Goto reinst_uninstall
    ${Else}
      Goto reinst_done
    ${EndIf}
  ${EndIf}

  reinst_uninstall:
    ${If} $WixMode = 1
      ; Установка WiX: деинсталлятор у неё свой, тихий вызов NSIS-деинсталлятора
      ; тут не годится.
      HideWindow
      ClearErrors
      !insertmacro CheckIfAppIsRunning "$INSTDIR\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"
      ReadRegStr $R1 HKLM "$R6" "UninstallString"
      ExecWait '$R1' $0
      BringToFront
      ${IfThen} ${Errors} ${|} StrCpy $0 2 ${|}
      ${If} $0 <> 0
        ; 1602 — человек закрыл окно установщика MSI: возвращаемся на страницу.
        ${If} $0 = 1602
          Abort
        ${EndIf}
        MessageBox MB_ICONEXCLAMATION "$(unableToUninstall)"
        Abort
      ${EndIf}
      Goto reinst_done
    ${EndIf}

    ; Прежняя версия NSIS: решение запоминаем, а снимает её установка —
    ; первым её этапом. Перед этим показываем свой экран удаления: человек
    ; видит, что именно исчезнет и куда.
    StrCpy $MP_REMOVE_OLD 1
    ReadRegStr $4 SHCTX "${MANUPRODUCTKEY}" ""
    StrCpy $MP_OLD_DIR $4
  reinst_done:
FunctionEnd

; Экран «Удаление старой версии» ---------------------------------------------
;
; Снимать старую версию — отдельным экраном, а не молча.
;
; Раньше установщик звал деинсталлятор прошлой версии тихо, и человек видел
; только как начинается распаковка: было не видно, что старая версия вообще
; уходит, и казалось, что «удалить перед установкой» не сработало.
;
; Теперь перед снятием показываем этот экран — тот же, что у деинсталлятора,
; и с тем же шрифтом. Само снятие делает установка, первым её этапом: там
; человек видит полосу прогресса и строку этапа.
;
; Экран показываем только когда человек выбрал «удалить перед установкой»:
; иначе снятие не нужно, и страница пропускается.
!macro MARINPDF_REMOVE_PAGE
  PageEx custom
    PageCallbacks MarinPdfRemoveCreate MarinPdfRemoveLeave
  PageExEnd
!macroend

; Экран снятия старой версии: создание.
Function MarinPdfRemoveCreate
  ; Экран нужен только когда старую версию снимаем.
  ${If} $MP_REMOVE_OLD != 1
    Abort
  ${EndIf}

  ; В тихом режиме экрана нет: ставить должны без вопросов.
  ${If} $PassiveMode = 1
    Abort
  ${EndIf}

  InitPluginsDir
  File "/oname=$PLUGINSDIR\mp-sidebar.bmp" "${SIDEBARIMAGE}"

  !insertmacro MP_CreateFonts

  nsDialogs::Create 1044
  Pop $0
  ${If} $(^RTL) = 1
    nsDialogs::SetRTL $(^RTL)
  ${EndIf}
  SetCtlColors $0 "" "${MP_BG}"

  !insertmacro MP_DrawSidebar

  !insertmacro MP_SetButtonText $mui.Button.Next $(mpUninstallButton)
  !insertmacro MP_SetButtonText $mui.Button.Back $(mpBackButton)
  !insertmacro MP_SetButtonText $mui.Button.Cancel $(mpCancelButton)

  ; Кнопки мастера рисует ядро NSIS — системным шрифтом.
  !insertmacro MP_ApplyChromeFonts

  ; Версия, которую снимаем. Если версия неизвестна (в реестре её нет) —
  ; надпись без номера.
  ${If} $MP_OLD_VER != ""
    nsis_tauri_utils::StrReplace "$(mpRemoveOldVersion)" "{version}" "$MP_OLD_VER"
    Pop $MP_REMOVE_LINE
  ${Else}
    StrCpy $MP_REMOVE_LINE "$(mpRemoveOldVersionUnknown)"
  ${EndIf}

  !insertmacro MP_Label $1 ${MP_TEXT_X} 16 303 26 "$(mpRemoveOldTitle)" "${MP_TEXT}" "${MP_BG}"
  SendMessage $1 ${WM_SETFONT} $MP_FontTitle 0
  !insertmacro MP_Label $2 ${MP_TEXT_X} 46 303 18 "$MP_REMOVE_LINE" "${MP_TEXT}" "${MP_BG}"
  SendMessage $2 ${WM_SETFONT} $MP_FontUI 0
  !insertmacro MP_Label $3 ${MP_TEXT_X} 72 303 36 "$(mpRemoveOldTop)" "${MP_MUTED}" "${MP_BG}"
  SendMessage $3 ${WM_SETFONT} $MP_FontUI 0
  !insertmacro MP_Label $4 ${MP_TEXT_X} 116 303 16 "$(mpUninstallWhere)" "${MP_MUTED}" "${MP_BG}"
  SendMessage $4 ${WM_SETFONT} $MP_FontPath 0
  !insertmacro MP_Label $5 ${MP_TEXT_X} 134 303 18 "$MP_OLD_DIR" "${MP_TEXT}" "${MP_BG}"
  SendMessage $5 ${WM_SETFONT} $MP_FontPath 0
  !insertmacro MP_Label $6 ${MP_TEXT_X} 162 303 36 "$(mpRemoveOldKeep)" "${MP_MUTED}" "${MP_BG}"
  SendMessage $6 ${WM_SETFONT} $MP_FontUI 0

  !insertmacro MP_Label $7 ${MP_TEXT_X} 228 303 16 "$(mpCopyright)" "${MP_MUTED}" "${MP_BG}"
  SendMessage $7 ${WM_SETFONT} $MP_FontPath 0

  ; Шапку MUI2 прячем — свой экран занимает всю страницу.
  Call MarinPdfLoadFullWindow
  nsDialogs::Show
  Call MarinPdfUnloadFullWindow
FunctionEnd

; Экран снятия старой версии: уход со страницы.
;
; Ничего не делаем: снятие делает установка, первым её этапом. Здесь только
; страховка — если флаг почему-то не стоит, снятие всё равно нужно.
Function MarinPdfRemoveLeave
  StrCpy $MP_REMOVE_OLD 1
FunctionEnd

; Снятие старой версии — первый этап установки.
;
; Деинсталлятор прошлой версии зовём тихо и на месте (/S /P _?=папка):
; человек уже ответил на двух экранах, и второе окно с подтверждением только
; путает. Тихий вызов заодно снимает экран удаления прошлой версии — у неё
; он свой, и в тихом режиме пропускается.
;
; Настройки при этом остаются: галочка «удалить мои настройки» живёт на
; экране удаления, а тихий вызов её не показывает — значит, и не трогает.
;
; Вызов делаем в тихом режиме, а не на экране: на экране удаления человек
; увидел бы чужое окно и второе подтверждение, а сообщение об ошибке
; «Не удалось удалить» ни о чём не говорило.
Function MarinPdfRemoveOld
  ; Папка прежней версии: она может отличаться от выбранной (человек мог
  ; поставить программу в другое место), и снимать надо ту, что стоит.
  ReadRegStr $4 SHCTX "${MANUPRODUCTKEY}" ""
  ${If} $4 == ""
    StrCpy $4 $INSTDIR
  ${EndIf}

  ; Приложение закрываем сами: пока marinPDF запущена, её файлы не
  ; удаляются, и установщик скажет «Не удалось удалить».
  !insertmacro CheckIfAppIsRunning "$4\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"

  ReadRegStr $R1 SHCTX "${UNINSTKEY}" "UninstallString"
  ${If} $R1 != ""
    StrCpy $R1 "$R1 /S /P _?=$4"
    ClearErrors
    ExecWait '$R1' $0
    ${IfThen} ${Errors} ${|} StrCpy $0 2 ${|}
  ${EndIf}

  ; Деинсталлятор, запущенный на месте (_?=), не удаляет сам себя и папку:
  ; сносим их здесь — новая установка займёт папку заново.
  ${If} $4 != ""
    Delete "$4\uninstall.exe"
    RMDir "$4"
  ${EndIf}

  ; Проверка: старая программа должна исчезнуть. Иначе установка шла бы
  ; поверх старых файлов, и человек получил бы смесь двух версий.
  ${If} ${FileExists} "$4\${MAINBINARYNAME}.exe"
    MessageBox MB_ICONEXCLAMATION "$(unableToUninstall)"
    Abort
  ${EndIf}
FunctionEnd
