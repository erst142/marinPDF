//! Пипетка: жесты вне приложения.
//!
//! Отдельный файл, а не строчка в `picker.rs`: проверка двигает курсор и
//! открывает лупу, а соседняя читает экран попиксельно — на одном экране они
//! мешают друг другу. Двоники cargo запускаются по очереди, а внутри одного
//! файла тесты идут параллельно, поэтому живёт такая проверка отдельно.

use marinpdf_lib::picker::sample;
use windows::Win32::Foundation::POINT;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    mouse_event, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN,
    MOUSEEVENTF_MIDDLEUP,
};
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, SetCursorPos};

/// Вне приложения левая кнопка проходит насквозь, средняя берёт цвет.
///
/// Настоящий крюк, настоящий сеанс. Крюк мыши глотает среднюю кнопку, пока
/// пипетка активна, — иначе колесо закрывало бы вкладку браузера; здесь
/// проверяется обратная сторона: глотая кнопка выбирает цвет. И заодно левая:
/// вне приложения она проходит насквозь, чтобы человек мог переключить
/// вкладку, а цвет берёт средней кнопкой или с зажатой «Ё».
///
/// Раньше «своё окно» определялось по прямоугольникам наших окон, и браузер,
/// лежавший поверх marinPDF, считался нашим: щелчок по вкладке гасился, а
/// пипетка брала цвет и сбрасывалась. Теперь своё окно — это то, что лежит
/// под курсором.
#[test]
fn вне_приложения_левая_кнопка_молчит_а_средняя_берёт_цвет() {
    // Наблюдатель поднимает крюк на время сеанса.
    marinpdf_lib::picker::start();

    let (reply, answer) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = reply.send(marinpdf_lib::picker::pick());
    });
    // Дать крюку встать.
    std::thread::sleep(std::time::Duration::from_millis(700));

    let mut original = POINT::default();
    let had_cursor = unsafe { GetCursorPos(&mut original) }.is_ok();
    // Щелчок уводим в угол экрана: там рабочий стол, а не наше окно.
    let screen = sample::virtual_screen();
    unsafe {
        let _ = SetCursorPos(screen.left + 1, screen.top + 1);
    }
    std::thread::sleep(std::time::Duration::from_millis(150));

    // Левая кнопка вне приложения проходит насквозь: сеанс должен остаться
    // жить. Если бы щелчок взял цвет, ответ пришёл бы тут же.
    unsafe {
        mouse_event(MOUSEEVENTF_LEFTDOWN, 0, 0, 0, 0);
        mouse_event(MOUSEEVENTF_LEFTUP, 0, 0, 0, 0);
    }
    std::thread::sleep(std::time::Duration::from_millis(700));
    assert!(
        answer.try_recv().is_err(),
        "левая кнопка вне приложения проходит насквозь и цвет не берёт"
    );

    // Средняя кнопка цвет берёт всегда — так сеанс и закрываем.
    unsafe {
        mouse_event(MOUSEEVENTF_MIDDLEDOWN, 0, 0, 0, 0);
        mouse_event(MOUSEEVENTF_MIDDLEUP, 0, 0, 0, 0);
    }

    let answer = answer.recv_timeout(std::time::Duration::from_secs(5));
    if had_cursor {
        unsafe {
            let _ = SetCursorPos(original.x, original.y);
        }
    }
    match answer {
        Ok(Ok(Some(color))) => {
            assert!(color.starts_with('#') && color.len() == 7, "цвет в виде #rrggbb: {color}")
        }
        other => panic!("средняя кнопка не взяла цвет: {other:?}"),
    }
}
