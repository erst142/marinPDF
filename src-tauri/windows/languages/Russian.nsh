; Языковые строки установщика marinPDF (русский).
;
; Это копия файла Tauri (tauri-bundler, тег tauri-cli-v2.12.6) с двумя
; правками и нашими строками:
;
; 1) Tauri пишет в своих файлах `{{product_name}}`, но Handlebars по
;    языковым файлам не прогоняет — человек увидел бы «{{product_name}} is
;    running!». Поэтому здесь ${PRODUCTNAME}, define есть в шаблоне.
; 2) Свои строки экранов — внизу.
;
; Файл подключает сам Tauri (bundle.windows.nsis.customLanguageFiles) и
; заменяет его собственный целиком: поэтому копия Tauri тут обязательна.

LangString addOrReinstall ${LANG_RUSSIAN} "Добавить/Переустановить компоненты"
LangString alreadyInstalled ${LANG_RUSSIAN} "Уже установлено"
LangString alreadyInstalledLong ${LANG_RUSSIAN} "${PRODUCTNAME} ${VERSION} уже установлен. Выберите действие, которое вы хотите выполнить и нажмите Далее для продолжения."
LangString appRunning ${LANG_RUSSIAN} "${PRODUCTNAME} запущен! Пожалуйста, закройте приложение и попробуйте еще раз."
LangString noPermissionToCloseApp ${LANG_RUSSIAN} "Нет прав на закрытие ${PRODUCTNAME}, закройте его и попробуйте снова"
LangString appRunningOkKill ${LANG_RUSSIAN} "${PRODUCTNAME} запущен!$\nНажмите OK чтобы закрыть приложение"
LangString chooseMaintenanceOption ${LANG_RUSSIAN} "Выберите действие, которое вы хотите выполнить."
LangString chooseHowToInstall ${LANG_RUSSIAN} "Выберите, как вы хотите установить ${PRODUCTNAME}."
LangString createDesktop ${LANG_RUSSIAN} "Добавить ярлык на рабочий стол"
LangString dontUninstall ${LANG_RUSSIAN} "Не удалять"
LangString dontUninstallDowngrade ${LANG_RUSSIAN} "Не удалять (Установка более ранних версий без удаления невозможна)"
LangString failedToKillApp ${LANG_RUSSIAN} "Не удалось закрыть ${PRODUCTNAME}. Пожалуйста, закройте приложение и попробуйте еще раз"
LangString installingWebview2 ${LANG_RUSSIAN} "Установка WebView2..."
LangString newerVersionInstalled ${LANG_RUSSIAN} "Более новая версия ${PRODUCTNAME} уже установлена! Не рекомендуется устанавливать более раннюю версию. Если вы действительно хотите установить эту версию, рекомендуется сначала удалить текущую. Выберите действие, которое вы хотите выполнить и нажмите Далее для продолжения."
LangString older ${LANG_RUSSIAN} "Более ранняя"
LangString olderOrUnknownVersionInstalled ${LANG_RUSSIAN} "$R4 версия ${PRODUCTNAME} уже установлена в вашей системе. Рекомендуется удалить текущую версию перед установкой. Выберите действие, которое вы хотите выполнить и нажмите Далее для продолжения."
LangString silentDowngrades ${LANG_RUSSIAN} "Установка более ранних версий в фоне невозможна, используйте установщик.$\n"
LangString unableToUninstall ${LANG_RUSSIAN} "Не удалось удалить старую версию ${PRODUCTNAME}. Закройте программу и запустите установщик снова."
LangString uninstallApp ${LANG_RUSSIAN} "Удалить ${PRODUCTNAME}"
LangString uninstallBeforeInstalling ${LANG_RUSSIAN} "Удалить перед установкой"
LangString unknown ${LANG_RUSSIAN} "Неизвестная"
LangString webview2AbortError ${LANG_RUSSIAN} "Не удалось установить WebView2! Приложение не может работать без него. Попробуйте перезапустить установщик."
LangString webview2DownloadError ${LANG_RUSSIAN} "Ошибка: Не удалось загрузить WebView2 - $0"
LangString webview2DownloadSuccess ${LANG_RUSSIAN} "WebView2 успешно загружен"
LangString webview2Downloading ${LANG_RUSSIAN} "Загрузка WebView2..."
LangString webview2InstallError ${LANG_RUSSIAN} "Ошибка: Не удалось установить WebView2, код выхода: $1"
LangString webview2InstallSuccess ${LANG_RUSSIAN} "WebView2 успешно установлен"
LangString deleteAppData ${LANG_RUSSIAN} "Также удалить мои настройки"
LangString mpDeleteAppDataHint ${LANG_RUSSIAN} "Подписи, история и другие настройки."

; --- Наши строки -----------------------------------------------------------
LangString mpBrand ${LANG_RUSSIAN} "marinPDF"
LangString mpCopyright ${LANG_RUSSIAN} "© 2026 marinPDF"
LangString mpEssence ${LANG_RUSSIAN} "Быстрый просмотр, редактирование и конвертация PDF"
LangString mpOptShellext ${LANG_RUSSIAN} "Интеграция в Проводник"
LangString mpOptShellextHint ${LANG_RUSSIAN} "Объединить в PDF и конвертировать в PDF"
LangString mpOptDesktop ${LANG_RUSSIAN} "Ярлык на рабочем столе"
LangString mpOptDefaultPdf ${LANG_RUSSIAN} "Сделать просмотрщиком PDF по умолчанию"
LangString mpPathLabel ${LANG_RUSSIAN} "Папка установки"
LangString mpPathChange ${LANG_RUSSIAN} "Изменить…"
LangString mpPathBrowseTitle ${LANG_RUSSIAN} "Выбор папки установки"
LangString mpPathNotWritable ${LANG_RUSSIAN} "В эту папку нельзя записать. Выберите другую."
LangString mpArrow ${LANG_RUSSIAN} "→"
LangString mpUpdateTitle ${LANG_RUSSIAN} "Обновление marinPDF"
LangString mpReinstallTitle ${LANG_RUSSIAN} "Переустановка marinPDF"
LangString mpUpdateButton ${LANG_RUSSIAN} "Обновить"
LangString mpReinstallButton ${LANG_RUSSIAN} "Переустановить"
LangString mpInstalling ${LANG_RUSSIAN} "Устанавливаем marinPDF"
LangString mpStageCheck ${LANG_RUSSIAN} "Проверка среды и закрытие запущенного приложения…"
LangString mpStageUnpack ${LANG_RUSSIAN} "Распаковка файлов программы…"
LangString mpStageRegister ${LANG_RUSSIAN} "Регистрация расширения Проводника и значков PDF…"
LangString mpStageShortcuts ${LANG_RUSSIAN} "Создание ярлыков…"
LangString mpStageDone ${LANG_RUSSIAN} "Установка завершена"
LangString mpUninstallTitle ${LANG_RUSSIAN} "Удаление marinPDF"
LangString mpUninstallTop ${LANG_RUSSIAN} "Будут удалены файлы программы, ярлыки и пункты меню Проводника."
LangString mpUninstallWhere ${LANG_RUSSIAN} "Программа удаляется из:"
LangString mpFinishTitle ${LANG_RUSSIAN} "Установка завершена"
LangString mpFinishText ${LANG_RUSSIAN} "marinPDF установлен и готов к работе."
LangString mpRunAfter ${LANG_RUSSIAN} "Запустить marinPDF"
LangString mpInstallButton ${LANG_RUSSIAN} "Установить"
LangString mpFinishButton ${LANG_RUSSIAN} "Готово"
LangString mpNextButton ${LANG_RUSSIAN} "Далее"
LangString mpBackButton ${LANG_RUSSIAN} "Назад"
LangString mpCancelButton ${LANG_RUSSIAN} "Отмена"
LangString mpUninstallButton ${LANG_RUSSIAN} "Удалить"
