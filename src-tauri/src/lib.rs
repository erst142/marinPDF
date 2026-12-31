//! marinPDF — локальный комбайн для работы с PDF.
//!
//! Всё, что делает приложение, происходит на этой машине: ни один файл не
//! уходит в сеть. Единственные сетевые действия — прямая передача между
//! устройствами в локальной сети, которую пользователь запускает сам.
//!
//! ## Устройство
//!
//! * `ops/*` — прикладные операции. Обычная библиотека на Rust, ничего не знает
//!   про Tauri, покрывается тестами и переиспользуется пакетным движком.
//! * `editor/*` — правка готового документа: замена картинок, аннотации,
//!   поток содержимого страницы, вёрстка блока текста. Как и `ops`, про
//!   Tauri не знает.
//! * `commands` — тонкая прослойка между интерфейсом и ядром.
//! * `pdfdoc`, `textfont`, `imaging`, `icc` — низкоуровневые кирпичи для работы
//!   со структурой PDF, шрифтами, растром и цветом.
//! * `pdfstream` — потоковая запись PDF: объекты уходят на диск по мере
//!   готовности, а не копятся в памяти до `save`.
//! * `djvu_reader` — чтение DjVu внутри процесса, постранично.
//! * `pdfium_engine` — подключение движка PDFium для растеризации и разбора
//!   текстового слоя.
//! * `textprobe` — дешёвый признак «есть ли на странице текстовый слой»:
//!   разбор потока содержимого вместо обхода документа через движок.
//! * `pageproto` — протокол `pdfpage://`: страницы уезжают в интерфейс
//!   картинками, а не base64-строками через IPC.
//! * `p2p` — прямая передача файлов.
//! * `ai` — менеджер моделей: профиль машины, каталог, свои файлы и службы.

pub mod ai;
pub mod book;
pub mod commands;
pub mod djvu_reader;
pub mod editor;
pub mod error;
pub mod fxengine;
pub mod icc;
pub mod imaging;
pub mod nmt;
pub mod opening;
pub mod ops;
pub mod p2p;
pub mod pageproto;
pub mod doccache;
pub mod pdfdoc;
pub mod pdfload;
pub mod pdfium_engine;
pub mod pdfstream;
pub mod picker;
pub mod ppocr;
pub mod print;
pub mod scan;
pub mod share;
pub mod textfont;
pub mod textprobe;
pub mod update;
pub mod util;
pub mod winocr;
pub mod wintheme;

use tauri::{Emitter, Manager};

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // Ключи запуска WebView2 задаются в `tauri.conf.json` полем
    // `additionalBrowserArgs`, и `--disable-pinch` там больше нет — намеренно.
    //
    // Флаг ставили, чтобы щипок доходил до DOM. Логика была обратной нужной.
    //
    // `--disable-pinch` — это `kDisablePinch` в Chromium, и отключает он не
    // зум, а обработку самого жеста. А именно она и синтезирует для страницы
    // события `wheel` с `ctrlKey`, на которых держится наш масштаб. То есть
    // ключ забирал ровно то, ради чего его ставили.
    //
    // Там же и вторая половина той же ошибки: `"zoomHotkeysEnabled"` теперь
    // `true`, а не `false`. В `wry` (`webview2/mod.rs`) этот признак идёт
    // сразу в два параметра WebView2 — `IsZoomControlEnabled` и
    // `IsPinchZoomEnabled`, — и выключение второго снова гасит жест целиком.
    // Правильный порядок другой: жест **включён**, события до страницы
    // доходят, а масштабирование окна останавливает наш собственный
    // `preventDefault` в `app/view.tsx`. Так это и работает в обычном браузере.
    //
    // Раньше эти ключи вообще задавались через `std::env::set_var` — и это
    // была ошибка: к этому моменту в процессе уже живут чужие потоки (ONNX
    // Runtime поднимает пул в статических инициализаторах), а правка блока
    // окружения на ходу — гонка. Предсказуемо она не падает, зато изредка
    // роняет процесс в произвольном месте, и искать такое приходится по коду
    // исключения.
    // Логгер ставится первым делом и стоит здесь навсегда.
    //
    // Повод не умозрительный. Среда выполнения сообщает о неудачном создании
    // окна **только** через `log::error!` (`tauri-runtime-wry`, ветка
    // `Message::CreateWindow`): в карту окно не попадает, а наружу не уходит
    // ни паники, ни строки. Снаружи это выглядит как успешный `build()` при
    // несуществующем окне — и ищется такое часами. Плагины Tauri сообщают о
    // своих бедах тем же способом.
    //
    // Пишем в stderr, а не в файл: в разработке это консоль `tauri dev`, в
    // собранном приложении — ничего, и заводить журнал на диске мы не хотим
    // намеренно. Программа, которая умеет вымарывать из документов фамилии,
    // не должна оставлять рядом файл с путями к ним.
    struct Stderr;
    impl log::Log for Stderr {
        fn enabled(&self, _: &log::Metadata) -> bool {
            true
        }
        fn log(&self, record: &log::Record) {
            eprintln!("[{} {}] {}", record.level(), record.target(), record.args());
        }
        fn flush(&self) {}
    }
    static LOGGER: Stderr = Stderr;
    let _ = log::set_logger(&LOGGER);
    log::set_max_level(log::LevelFilter::Trace);

    // Задание из проводника: конвертация или объединение. У него своё окно —
    // с ходом работы, — поэтому оно уходит в отдельный запуск приложения.
    // Проверка стоит до плагина «один экземпляр» нарочно: иначе при запущенном
    // приложении плагин передал бы аргументы ему, и тот открыл бы документ
    // вкладкой вместо конвертации.
    //
    // `args_os`, а не `args`: та падает на аргументе, который не прочесть
    // строкой, а падение здесь — это файл, который не сконвертировали.
    let arguments: Vec<String> = std::env::args_os()
        .skip(1)
        .filter_map(|arg| arg.into_string().ok())
        .collect();
    if let Some(job) = ops::shell_job::parse(arguments.iter().cloned()) {
        run_shell_job(job);
        return;
    }

    // Пункт меню в новом меню Проводника Windows 11: установщик зовёт программу
    // (`marinpdf.exe --register-shellext`), чтобы поставить или снять пакет
    // MSIX с расширением оболочки. Окна здесь нет: установщику нужен код
    // возврата, а не редактор. Проверка стоит до плагина «один экземпляр» —
    // иначе при запущенном приложении аргументы ушли бы живому окну.
    if let Some(request) = ops::shellext::shell_request(arguments.iter().cloned()) {
        std::process::exit(ops::shellext::run_from_shell(&request));
    }

    // Печать из проводника — «Печать» в меню файла или файл, брошенный на
    // принтер, — когда marinPDF назначен программой для PDF. Окна здесь нет:
    // напечатали и вышли. Проверка стоит до плагина «один экземпляр» нарочно:
    // иначе при запущенном приложении он передал бы аргументы ему, и тот
    // открыл бы файл вкладкой вместо печати.
    if let Some(request) = print::shell_request(std::env::args().skip(1)) {
        std::process::exit(print::print_from_shell(&request));
    }

    // Пункты контекстного меню Проводника включены по умолчанию: обычный запуск
    // их ставит, если человек их сам не выключал. Работа уходит в фоновый
    // поток — она запускает PowerShell, а окно должно появиться сразу.
    std::thread::spawn(|| {
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        if let Err(error) = ops::explorer::ensure_default(&exe) {
            log::warn!("[marinPDF] Пункты меню Проводника не включены: {error}");
        }
    });

    // Файлы, которыми запустили программу, — в очередь на открытие.
    //
    // Проводник при выборе нескольких файлов запускает программу **по разу на
    // файл**: этот запуск — первый из них, остальные копии передадут свои
    // аргументы уже запущенной (плагин «один экземпляр»). Файлы копятся в
    // очереди в ядре, а не летят событием: событие ушло бы в пустоту, пока
    // интерфейс не подписан, и файл потерялся бы. Очередь — `opening`.
    opening::queue(opening::files_from_args(arguments.iter().cloned()));

    #[allow(unused_mut)]
    let mut builder = tauri::Builder::default();

    // Плагин «один экземпляр» идёт **первым** и не просто так: плагины
    // запускаются в порядке добавления, и перехватить запуск второй копии
    // нужно раньше, чем что-либо успеет захватить ресурсы. Так написано и в
    // его документации.
    //
    // Что здесь происходит. Пользователь открывает PDF из проводника, Windows
    // запускает вторую копию приложения и передаёт ей путь аргументом. Плагин
    // эту копию гасит, а аргументы отдаёт уже работающему процессу — сюда.
    // Дальше дело за интерфейсом: он откроет файл новой вкладкой.
    #[cfg(desktop)]
    {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            // Первый аргумент — путь к самому исполняемому файлу.
            let files = opening::files_from_args(argv.into_iter().skip(1));

            // Окно поднимаем всегда, даже когда открывать нечего: щелчок по
            // ярлыку уже запущенной программы должен показывать её окно, а не
            // выглядеть как «ничего не произошло».
            //
            // Пока идёт загрузка, показывать нечего: человек и так видит
            // загрузочное окно, и главное ещё пустое.
            if app.get_webview_window("splash").is_none() {
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.unminimize();
                    let _ = window.show();
                    let _ = window.set_focus();
                }
            }
            if !files.is_empty() {
                // Файл кладём в очередь **до** события: очередь переживёт
                // момент, когда интерфейс ещё не подписан, а событие — нет.
                //
                // Это и есть причина, по которой из проводника открывался
                // только первый файл из выбранных: программа поднимается
                // несколько секунд, вторая копия приходит сразу, а интерфейс
                // на событие ещё не подписан — и файл пропадал.
                opening::queue(files.clone());
                let _ = app.emit("app://open-files", files);
            }
        }));
    }

    builder
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .manage(commands::JobRegistry::default())
        .manage(pageproto::Sources::default())
        // Задание из проводника: в обычном запуске его нет, но команда
        // «окно подписалось» должна быть на месте — иначе она была бы
        // зарегистрирована только в одном из двух запусков.
        .manage(ops::shell_job::Pending::default())
        // Свой протокол для картинок страниц.
        //
        // Регистрируется **асинхронным**: обработчик зовётся в потоке окна, и
        // растеризовать страницу прямо в нём — значит подвесить интерфейс на
        // всё её время. Ответ подаётся из очереди отрисовки, своим потоком.
        //
        // Политику безопасности надо править вместе с этой строкой: адрес
        // должен стоять в `img-src` и `connect-src` обеих политик,
        // `csp` и `devCsp`.
        .register_asynchronous_uri_scheme_protocol(pageproto::SCHEME, pageproto::handle)
        .setup(|app| {
            // Пункты контекстного меню Проводника включены по умолчанию: обычный
            // запуск их ставит, если человек их сам не выключал. Работа уходит в
            // фоновый поток — она запускает PowerShell, а окно должно появиться
            // сразу. Здесь, а не до билдера: вторую копию программы плагин
            // «один экземпляр» гасит раньше, и делать ей нечего.
            std::thread::spawn(|| {
                let Ok(exe) = std::env::current_exe() else {
                    return;
                };
                if let Err(error) = ops::explorer::ensure_default(&exe) {
                    log::warn!("[marinPDF] Пункты меню Проводника не включены: {error}");
                }
            });

            // Загрузочное окно.
            //
            // Главное окно создаётся скрытым (`visible: false` в
            // `tauri.conf.json`) и показывается, когда интерфейс готов. Без
            // этого при запуске человек видел белый прямоугольник: окно
            // успевало появиться раньше, чем веб-страница отрисовала первую
            // тёмную рамку.
            //
            // Страница загрузки — обычный HTML без скрипта (`splash.html`),
            // поэтому рисуется мгновенно: ни сборщика, ни шрифтов, ни
            // запросов. Цвет окна совпадает с темой приложения, иначе на
            // переходе моргал бы.
            //
            // Аргументы браузера у загрузочного окна должны быть ровно те,
            // что у главного. WebView2 держит на каждое окружение свой
            // профиль, и второе окружение с другими настройками он не
            // создаёт: отказывает `ERROR_INVALID_STATE` (0x8007139F), и
            // окно остаётся пустым. А настройки разъезжаются из-за мелочи:
            // главное окно берёт аргументы из `tauri.conf.json` как есть, а
            // окно без них получает от `wry` строку по умолчанию, к которой
            // тот добавляет ещё `--autoplay-policy=...`. Строку берём из
            // конфига, чтобы расхождение не появилось само собой.
            let browser_args = app
                .config()
                .app
                .windows
                .iter()
                .find(|window| window.label == "main")
                .and_then(|window| window.additional_browser_args.clone());

            // Билдер окна держит ссылку на приложение, а дальше по коду
            // `app` нужен свободным — поэтому окно живёт в своём блоке, а
            // билдеру достаётся `AppHandle`, а не заимствованный `app`.
            {
                let handle = app.handle().clone();
                let mut splash = tauri::WebviewWindowBuilder::new(&handle, "splash", tauri::WebviewUrl::App("splash.html".into()))
                    .title("marinPDF")
                    .inner_size(360.0, 264.0)
                    .decorations(false)
                    .resizable(false)
                    .skip_taskbar(true)
                    .always_on_top(true)
                    .center()
                    .background_color(tauri::window::Color(0x14, 0x14, 0x16, 0xff));
                if let Some(args) = browser_args {
                    splash = splash.additional_browser_args(&args);
                }
                splash.build()?;
            }

            // Страховка: если интерфейс не откликнулся (ошибка в скрипте,
            // зависший движок), окно всё равно нужно показать. Иначе человек
            // смотрит на загрузочный экран и не понимает, что делать.
            let handle = app.handle().clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_secs(12));
                if let Some(splash) = handle.get_webview_window("splash") {
                    let _ = splash.close();
                }
                if let Some(window) = handle.get_webview_window("main") {
                    if !window.is_visible().unwrap_or(false) {
                        let _ = window.maximize();
                        let _ = window.show();
                    }
                }
            });

            // PDFium подключается динамически, и библиотеку нужно найти. В
            // собранном приложении она лежит среди ресурсов бандла, в режиме
            // разработки — в каталоге `src-tauri/resources`.
            if let Ok(dir) = app.path().resource_dir() {
                pdfium_engine::set_resource_dir(dir);
            }

            // Пробуем поднять движок сразу, чтобы проблема с библиотекой
            // всплыла при запуске, а не посреди работы пользователя.
            if let Err(error) = pdfium_engine::pdfium() {
                eprintln!("[marinPDF] Движок PDFium недоступен: {error}");
            }

            // Брошенное прошлыми запусками — после сбоя черновики удалять
            // было некому, а среди них бывают версии документа до цензуры.
            // Своим потоком: обход папки не должен задерживать окно. Каталоги
            // файлов, которые этот запуск открывает, уборка не трогает: файл
            // из временной папки открывают и двойным щелчком в проводнике. `args_os`, а не
            // `args`: та падает на аргументе, который не прочесть строкой, а
            // падение здесь — это окно, которое не открылось.
            let arguments = std::env::args_os().skip(1).filter_map(|arg| arg.into_string().ok());
            let opening_files: Vec<std::path::PathBuf> = opening::files_from_args(arguments)
                .into_iter()
                .map(std::path::PathBuf::from)
                .collect();
            std::thread::spawn(move || {
                let removed =
                    util::sweep_scratch(std::time::Duration::from_secs(24 * 60 * 60), &opening_files);
                if removed > 0 {
                    log::info!("убрано брошенных временных каталогов: {removed}");
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            // --- окружение ---
            commands::app_environment,
            commands::app_ready,
            commands::system_theme,
            commands::file_stat,
            commands::classify_file,
            commands::book_external_resources,
            commands::book_fetch_external,
            commands::book_cache_info,
            commands::book_cache_clear,
            commands::suggest_output,
            commands::claim_scratch_file,
            commands::scratch_document,
            commands::discard_drafts,
            commands::reveal_in_explorer,
            commands::take_open_files,
            commands::print_document,
            commands::warm_up_printer,
            commands::printer_warm,
            commands::list_printers,
            commands::printer_paper,
            commands::printer_capabilities,
            commands::print_with_system_dialog,
            commands::printer_properties,
            commands::share_document,
            commands::copy_document,
            commands::get_explorer_context_menu_status,
            commands::set_explorer_context_menu,
            commands::shell_progress_ready,
            commands::shell_job_open_after,
            commands::set_shell_job_open_after,
            commands::get_modern_context_menu_status,
            commands::set_modern_context_menu,
            // --- чтение ---
            commands::document_info,
            commands::document_text_layer,
            commands::grant_page_access,
            commands::repoint_page_access,
            commands::system_cursor_size,
            commands::revoke_page_access,
            commands::set_page_viewport,
            commands::extract_text,
            commands::search_document,
            commands::document_outline,
            commands::form_fields,
            commands::get_form_fields,
            commands::save_form_fields,
            commands::crossref_headings,
            commands::glossary,
            commands::refresh_terms,
            // --- организация ---
            commands::new_document,
            commands::merge_documents,
            commands::split_document,
            commands::extract_pages,
            commands::delete_pages,
            commands::detect_blank_pages,
            commands::remove_blank_pages,
            commands::organize_pages,
            commands::insert_pages,
            commands::rotate_pages,
            // --- оптимизация ---
            commands::compress_document,
            commands::estimate_compressed_size,
            commands::compress_to_target_size,
            commands::repair_document,
            // --- редактирование ---
            commands::add_watermark,
            commands::add_page_numbers,
            commands::crop_document,
            commands::detect_content_box,
            commands::apply_stamps,
            commands::apply_bates,
            // --- защита ---
            commands::protect_document,
            commands::unlock_document,
            commands::remove_restrictions,
            commands::inspect_protection,
            // --- приватность ---
            commands::pii_presets,
            commands::scan_sensitive,
            commands::redact_document,
            commands::privacy_audit,
            commands::shred_metadata,
            // --- конвертация в PDF ---
            commands::images_to_pdf,
            commands::office_to_pdf,
            commands::office_engines,
            commands::html_to_pdf,
            commands::djvu_to_pdf,
            commands::text_to_pdf,
            commands::open_as_pdf,
            // --- конвертация из PDF ---
            commands::pdf_to_images,
            commands::pdf_to_text,
            commands::pdf_to_markdown,
            commands::pdf_to_docx,
            commands::pdf_to_xlsx,
            commands::pdf_to_pptx,
            commands::pdf_to_pdfa,
            // --- данные ---
            commands::extract_tables,
            commands::export_tables,
            commands::compare_documents,
            // --- распознавание ---
            commands::ocr_engine_info,
            commands::ocr_extract_text,
            commands::ocr_make_searchable,
            commands::ocr_images_to_pdf,
            commands::ocr_cancel,
            commands::op_cancel,
            // --- разметка ---
            commands::apply_markup,
            commands::remove_markup,
            commands::system_fonts,
            commands::pick_screen_color,
            commands::screen_color_under_cursor,
            // --- редактор ---
            commands::editor_list_images,
            commands::editor_replace_image,
            commands::editor_add_annotations,
            commands::editor_read_content,
            commands::editor_write_content,
            commands::editor_insert_text,
            commands::editor_list_text,
            commands::editor_replace_text,
            commands::editor_list_lines,
            commands::editor_replace_line,
            commands::editor_replace_all_text,
            commands::editor_list_frames,
            commands::editor_commit_text_frame,
            commands::editor_recognize_frame_text,
            commands::layout_model_status,
            commands::editor_insert_image,
            commands::editor_remove_image,
            commands::editor_extract_image,
            commands::editor_transform_image,
            commands::review_list,
            commands::review_add,
            commands::review_reply,
            commands::review_set_state,
            commands::review_edit,
            commands::review_delete,
            commands::review_clear,
            commands::add_link,
            commands::add_link_rects,
            commands::remove_link,
            commands::autolink,
            commands::qr_region_codes,
            commands::qr_save_links,
            commands::open_link,
            // --- перевод ---
            commands::translator_status,
            commands::translate_text,
            commands::translate_document,
            commands::translate_cancel,
            commands::translate_local_engines,
            commands::download_translation_model,
            commands::remove_translation_model,
            // --- менеджер моделей ---
            commands::ai_settings,
            commands::ai_set_settings,
            commands::ai_manager_view,
            commands::ai_install_model,
            commands::ai_forget_model,
            commands::ai_import_model_file,
            commands::ai_save_endpoint,
            commands::ai_test_endpoint,
            commands::ai_test_connection,
            commands::ai_get_endpoint,
            commands::ai_probe_local_servers,
            commands::ai_set_models_dir,
            commands::ai_save_provider_key,
            commands::ai_check_updates,
            commands::ai_update_model,
            // --- автоматизация ---
            commands::batch_run,
            commands::batch_cancel,
            commands::batch_answer,
            commands::collect_pdf_files,
            // --- обновление ---
            commands::app_update_check,
            commands::app_update_download,
            commands::app_update_install,
            commands::app_update_cancel,
            // --- оцифровка ---
            commands::scanner_support,
            commands::scanner_capabilities,
            commands::scan_start,
            commands::scan_cancel,
            commands::detect_scan_orientation,
            commands::scan_zoom_image,
            commands::scan_filtered_frame,
            commands::scanner_select_device,
            commands::scan_documents,
            commands::analyse_scan,
            commands::snap_scan_corner,
            commands::preview_scan_page,
            commands::export_scan_pdf,
            commands::export_scan_images,
            // --- прямая передача ---
            commands::p2p_send,
            commands::p2p_cancel,
            commands::p2p_receive,
        ])
        .build(tauri::generate_context!())
        .expect("не удалось запустить приложение")
        .run(|_app, event| {
            // Последняя попытка удалить черновики, которые были заняты, когда
            // их отдал интерфейс. Не вышло и сейчас — каталог уберёт уборка при
            // запуске, когда ему исполнятся сутки.
            if let tauri::RunEvent::Exit = event {
                util::retry_deferred_drafts();
            }
        });
}

/// Задание из проводника: окно прогресса вместо редактора.
///
/// ## Почему отдельный запуск
///
/// Редактор здесь не нужен: человек нажал пункт меню и ждёт PDF рядом с
/// файлом. Окно редактора только мешало бы — оно открылось бы пустым и
/// висело бы рядом с прогрессом. Поэтому программа поднимает ровно одно
/// окно: прогресса.
///
/// ## Почему работа начинается не сразу
///
/// Задание ждёт, пока страница подпишется на ход работы
/// ([`commands::shell_progress_ready`]). Иначе первые шаги — а это первый
/// файл — уедут в пустоту, и человек увидит окно, в котором ничего не
/// происходит.
fn run_shell_job(job: ops::shell_job::Job) {
    let mut context = tauri::generate_context!();
    // Аргументы браузера — те же, что у главного окна: WebView2 держит на
    // каждое окружение свой профиль, и окружение с другими настройками он не
    // создаёт (подробнее — в комментарии к загрузочному окну). Читаем их
    // до очистки списка окон.
    let browser_args = context
        .config()
        .app
        .windows
        .iter()
        .find(|window| window.label == "main")
        .and_then(|window| window.additional_browser_args.clone());
    // Главного окна в этом запуске нет: работа идёт в окне прогресса.
    context.config_mut().app.windows.clear();

    tauri::Builder::default()
        .manage(ops::shell_job::Pending::with(job))
        .invoke_handler(tauri::generate_handler![commands::shell_progress_ready])
        .setup(move |app| {
            let handle = app.handle().clone();
            let mut window = tauri::WebviewWindowBuilder::new(
                &handle,
                "progress",
                tauri::WebviewUrl::App("progress.html".into()),
            )
            .title("marinPDF")
            .inner_size(420.0, 300.0)
            .decorations(false)
            .resizable(false)
            .skip_taskbar(true)
            .always_on_top(true)
            .center()
            .background_color(tauri::window::Color(0x14, 0x14, 0x16, 0xff));
            if let Some(args) = browser_args.clone() {
                window = window.additional_browser_args(&args);
            }
            if let Err(error) = window.build() {
                // Окна нет — работаем без него. Это бывает, когда не
                // работает WebView2: конвертация от него не зависит, и
                // молча ничего не сделать нельзя. Работа идёт здесь, до
                // запуска приложения, а о результате говорит системное
                // сообщение.
                eprintln!("[marinPDF] Окно прогресса не открылось: {error}");
                let job = app.state::<ops::shell_job::Pending>().take();
                if let Some(job) = job {
                    let outcome = ops::shell_job::run(&job, |_| {});
                    let code = if outcome.ok { 0 } else { 1 };
                    // По настройке результат открывается в приложении — так же,
                    // как и при окне прогресса.
                    if outcome.ok && ops::shell_job::open_after() {
                        ops::shell_job::open_in_app(&outcome.files);
                    }
                    ops::notify::report(&outcome.message, code != 0, code);
                    std::process::exit(code);
                }
            }
            Ok(())
        })
        .build(context)
        .expect("не удалось запустить окно прогресса")
        .run(|_app, event| {
            // Код выхода — по итогу работы: ошибка должна оставаться ошибкой.
            if let tauri::RunEvent::Exit = event {
                std::process::exit(ops::shell_job::EXIT_CODE.load(std::sync::atomic::Ordering::Relaxed));
            }
        });
}
