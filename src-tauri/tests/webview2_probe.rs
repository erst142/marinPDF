//! Один раз: есть ли у WebView2 встроенный переводчик.
//!
//! Translator API описан Microsoft для браузера Edge. Рантайм WebView2 —
//! другой продукт на том же движке, и встроенного ИИ в нём может не быть
//! вовсе. Проверяем прямо: поднимаем пустой WebView2 и спрашиваем у него про
//! `Translator`.
//!
//! Ответ на WebView2 Runtime 157 (15 ноября 2026):
//! `{"translator":"undefined","detector":"undefined"}` — встроенного ИИ в
//! рантайме нет. Перевод «на устройстве» через WebView2 поэтому и не
//! делался: брать было нечем.
//!
//! Пробник оставлен, чтобы это не пришлось выяснять заново: смена версии
//! рантайма может изменить ответ.
//!
//! `#[ignore]`: нужно окно. Запуск:
//! `cargo test --test webview2_probe -- --ignored --nocapture`.

use std::sync::mpsc;

use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    wait_with_pump, CoTaskMemPWSTR, CreateCoreWebView2ControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler, ExecuteScriptCompletedHandler,
    NavigationCompletedEventHandler,
};
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, RegisterClassW, WNDCLASSW, WS_OVERLAPPEDWINDOW,
};

/// Что запрашиваем у страницы.
const QUESTION: &str =
    "JSON.stringify({translator: typeof Translator, detector: typeof LanguageDetector})";

/// Обработчик окна: ничего не делает, окно нужно только как родитель.
unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    DefWindowProcW(hwnd, message, wparam, lparam)
}

#[test]
#[ignore]
fn webview2_is_asked_about_the_translator() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let environment = {
        let (tx, rx) = mpsc::channel();
        CreateCoreWebView2EnvironmentCompletedHandler::wait_for_async_operation(
            Box::new(|handler| unsafe {
                CreateCoreWebView2Environment(&handler).map_err(webview2_com::Error::WindowsError)
            }),
            Box::new(move |code, environment| {
                let _ = tx.send((code, environment));
                Ok(())
            }),
        )
        .expect("среда WebView2");
        let (_, environment) = rx.recv().expect("ответ среды");
        environment.expect("среда WebView2 не создалась")
    };

    let controller = {
        let (tx, rx) = mpsc::channel();
        // Контроллеру нужен родитель — окно. Оно не показывается: окно нужно
        // только как родитель.
        let parent = unsafe {
            let class = WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                lpszClassName: w!("MarinProbe"),
                ..Default::default()
            };
            RegisterClassW(&class);
            CreateWindowExW(
                Default::default(),
                w!("MarinProbe"),
                w!("MarinProbe"),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                200,
                200,
                None,
                None,
                None,
                None,
            )
            .unwrap_or_default()
        };
        CreateCoreWebView2ControllerCompletedHandler::wait_for_async_operation(
            Box::new(move |handler| unsafe {
                environment
                    .CreateCoreWebView2Controller(parent, &handler)
                    .map_err(webview2_com::Error::WindowsError)
            }),
            Box::new(move |code, controller| {
                let _ = tx.send((code, controller));
                Ok(())
            }),
        )
        .expect("контроллер WebView2");
        let (_, controller) = rx.recv().expect("ответ контроллера");
        controller.expect("контроллер WebView2 не создался")
    };

    let webview = unsafe { controller.CoreWebView2().expect("страница WebView2") };

    // Спрашивать надо в документе, а не в пустоте.
    {
        let (tx, rx) = mpsc::channel();
        let handler = NavigationCompletedEventHandler::create(Box::new(move |_sender, _args| {
            let _ = tx.send(());
            Ok(())
        }));
        let mut token = 0i64;
        unsafe {
            webview.add_NavigationCompleted(&handler, &mut token)
                .expect("подписаться на загрузку");
            let url = CoTaskMemPWSTR::from("about:blank");
            webview.Navigate(*url.as_ref().as_pcwstr())
                .expect("открыть страницу");
            let _ = wait_with_pump(rx);
            webview.remove_NavigationCompleted(token).ok();
        }
    }

    let (tx, rx) = mpsc::channel();
    ExecuteScriptCompletedHandler::wait_for_async_operation(
        Box::new(move |handler| unsafe {
            let script = CoTaskMemPWSTR::from(QUESTION);
            webview
                .ExecuteScript(*script.as_ref().as_pcwstr(), &handler)
                .map_err(webview2_com::Error::WindowsError)
        }),
        Box::new(move |code, result| {
            let _ = tx.send((code, result));
            Ok(())
        }),
    )
    .expect("выполнить скрипт");
    let (_, result) = rx.recv().expect("ответ страницы");
    let answer = result;
    eprintln!("WebView2 отвечает: {answer}");
    assert!(
        answer.contains("translator"),
        "страница не ответила про Translator: {answer}"
    );
}
