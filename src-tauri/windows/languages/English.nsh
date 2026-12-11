; Языковые строки установщика marinPDF (English).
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

LangString addOrReinstall ${LANG_ENGLISH} "Add/Reinstall components"
LangString alreadyInstalled ${LANG_ENGLISH} "Already Installed"
LangString alreadyInstalledLong ${LANG_ENGLISH} "${PRODUCTNAME} ${VERSION} is already installed. Select the operation you want to perform and click Next to continue."
LangString appRunning ${LANG_ENGLISH} "${PRODUCTNAME} is running! Please close it first then try again."
LangString noPermissionToCloseApp ${LANG_ENGLISH} "Insufficient permissions to close ${PRODUCTNAME}, please close it and try again"
LangString appRunningOkKill ${LANG_ENGLISH} "${PRODUCTNAME} is running!$\nClick OK to kill it"
LangString chooseMaintenanceOption ${LANG_ENGLISH} "Choose the maintenance option to perform."
LangString chooseHowToInstall ${LANG_ENGLISH} "Choose how you want to install ${PRODUCTNAME}."
LangString createDesktop ${LANG_ENGLISH} "Create desktop shortcut"
LangString dontUninstall ${LANG_ENGLISH} "Do not uninstall"
LangString dontUninstallDowngrade ${LANG_ENGLISH} "Do not uninstall (Downgrading without uninstall is disabled for this installer)"
LangString failedToKillApp ${LANG_ENGLISH} "Failed to kill ${PRODUCTNAME}. Please close it first then try again"
LangString installingWebview2 ${LANG_ENGLISH} "Installing WebView2..."
LangString newerVersionInstalled ${LANG_ENGLISH} "A newer version of ${PRODUCTNAME} is already installed! It is not recommended that you install an older version. If you really want to install this older version, it's better to uninstall the current version first. Select the operation you want to perform and click Next to continue."
LangString older ${LANG_ENGLISH} "older"
LangString olderOrUnknownVersionInstalled ${LANG_ENGLISH} "An $R4 version of ${PRODUCTNAME} is installed on your system. It's recommended that you uninstall the current version before installing. Select the operation you want to perform and click Next to continue."
LangString silentDowngrades ${LANG_ENGLISH} "Downgrades are disabled for this installer, can't proceed with the silent installer, please use the graphical interface installer instead.$\n"
LangString unableToUninstall ${LANG_ENGLISH} "Unable to remove the previous version of ${PRODUCTNAME}. Close the app and run the installer again."
LangString uninstallApp ${LANG_ENGLISH} "Uninstall ${PRODUCTNAME}"
LangString uninstallBeforeInstalling ${LANG_ENGLISH} "Uninstall before installing"
LangString unknown ${LANG_ENGLISH} "unknown"
LangString webview2AbortError ${LANG_ENGLISH} "Failed to install WebView2! The app can't run without it. Try restarting the installer."
LangString webview2DownloadError ${LANG_ENGLISH} "Error: Downloading WebView2 Failed - $0"
LangString webview2DownloadSuccess ${LANG_ENGLISH} "WebView2 bootstrapper downloaded successfully"
LangString webview2Downloading ${LANG_ENGLISH} "Downloading WebView2 bootstrapper..."
LangString webview2InstallError ${LANG_ENGLISH} "Error: Installing WebView2 failed with exit code $1"
LangString webview2InstallSuccess ${LANG_ENGLISH} "WebView2 installed successfully"
LangString deleteAppData ${LANG_ENGLISH} "Also delete my settings"
LangString mpDeleteAppDataHint ${LANG_ENGLISH} "Annotations, history and other settings."

; --- Наши строки -----------------------------------------------------------
LangString mpBrand ${LANG_ENGLISH} "marinPDF"
LangString mpCopyright ${LANG_ENGLISH} "© 2026 marinPDF"
LangString mpEssence ${LANG_ENGLISH} "Fast viewing, editing and converting of PDF"
LangString mpOptShellext ${LANG_ENGLISH} "Windows Explorer integration"
LangString mpOptShellextHint ${LANG_ENGLISH} "Merge to PDF and convert to PDF"
LangString mpOptDesktop ${LANG_ENGLISH} "Desktop shortcut"
LangString mpOptDefaultPdf ${LANG_ENGLISH} "Make marinPDF the default PDF viewer"
LangString mpPathLabel ${LANG_ENGLISH} "Install location"
LangString mpPathChange ${LANG_ENGLISH} "Change…"
LangString mpPathBrowseTitle ${LANG_ENGLISH} "Choose the install folder"
LangString mpPathNotWritable ${LANG_ENGLISH} "This folder cannot be written to. Please choose another one."
LangString mpArrow ${LANG_ENGLISH} "→"
LangString mpUpdateTitle ${LANG_ENGLISH} "Updating marinPDF"
LangString mpReinstallTitle ${LANG_ENGLISH} "Reinstalling marinPDF"
LangString mpUpdateButton ${LANG_ENGLISH} "Update"
LangString mpReinstallButton ${LANG_ENGLISH} "Reinstall"
LangString mpInstalling ${LANG_ENGLISH} "Installing marinPDF"
LangString mpStageCheck ${LANG_ENGLISH} "Checking the environment and closing the running app…"
LangString mpStageUnpack ${LANG_ENGLISH} "Unpacking the program files…"
LangString mpStageRegister ${LANG_ENGLISH} "Registering the Explorer extension and PDF icons…"
LangString mpStageShortcuts ${LANG_ENGLISH} "Creating shortcuts…"
LangString mpStageDone ${LANG_ENGLISH} "Installation complete"
LangString mpUninstallTitle ${LANG_ENGLISH} "Uninstalling marinPDF"
LangString mpUninstallTop ${LANG_ENGLISH} "The program files, shortcuts and Explorer menu items will be removed."
LangString mpUninstallWhere ${LANG_ENGLISH} "The program is being removed from:"
LangString mpFinishTitle ${LANG_ENGLISH} "Installation complete"
LangString mpFinishText ${LANG_ENGLISH} "marinPDF is installed and ready to work."
LangString mpRunAfter ${LANG_ENGLISH} "Launch marinPDF"
LangString mpInstallButton ${LANG_ENGLISH} "Install"
LangString mpFinishButton ${LANG_ENGLISH} "Finish"
LangString mpNextButton ${LANG_ENGLISH} "Next"
LangString mpBackButton ${LANG_ENGLISH} "Back"
LangString mpCancelButton ${LANG_ENGLISH} "Cancel"
LangString mpUninstallButton ${LANG_ENGLISH} "Uninstall"
