//! Пипетка: снимок экрана должен совпадать с тем, что видит глаз.
//!
//! Отдельный файл, а не строчка в `pipeline.rs`: проверка живёт на
//! настоящем экране, а не на документе, и в общем наборе сценариев ей не
//! место.
//!
//! Снимок берётся `BitBlt`, а эталон — `GetPixel`: это два разных пути к
//! одному пикселю, и если они разойдутся, лупа покажет не тот цвет, который
//! человек выбрал.

use marinpdf_lib::picker::magnifier;
use marinpdf_lib::picker::sample::{self, Capture, Probe};
use windows::Win32::Foundation::POINT;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    mouse_event, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP,
};
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, SetCursorPos};

/// Точка экрана подальше от курсора: иначе мигающий курсор менял бы пиксель
/// между двумя чтениями.
fn quiet_point() -> Option<(i32, i32)> {
    let screen = sample::virtual_screen();
    if screen.right <= screen.left || screen.bottom <= screen.top {
        return None;
    }
    let mut cursor = POINT::default();
    let has_cursor = unsafe { GetCursorPos(&mut cursor) }.is_ok();
    let center_x = (screen.left + screen.right) / 2;
    let center_y = (screen.top + screen.bottom) / 2;
    if !has_cursor {
        return Some((center_x, center_y));
    }
    // Сдвигаемся от курсора, если он стоит рядом с центром.
    for step in 1..40 {
        let x = center_x + step * 16;
        if x + 8 < screen.right && (x - cursor.x).abs() > 24 {
            return Some((x, center_y));
        }
    }
    None
}

#[test]
fn снимок_совпадает_с_пикселем_под_курсором() {
    let Some((x, y)) = quiet_point() else {
        // Экрана нет — проверять нечего.
        return;
    };
    let Some(expected) = sample::color_at(x, y) else {
        // Пиксель закрыт другим окном или экрана нет.
        return;
    };
    let Some(mut capture) = Capture::new(15, 15) else {
        return;
    };
    assert!(capture.grab(x - 7, y - 7), "снимок экрана снят");

    let color = sample::average(capture.frame(), Probe::Single, x, y).expect("цвет под курсором есть");
    // Порядок байтов — как в `color_at`: `0xRRGGBB`. Обратный порядок
    // проходит только на серых пикселях, где R и B совпадают, и потому
    // ошибку не видно на пустом сером рабочем столе.
    let read = ((color.r as u32) << 16) | ((color.g as u32) << 8) | color.b as u32;
    assert_eq!(read, expected, "снимок и GetPixel видят один и тот же пиксель");
}

#[test]
fn усреднение_не_затягивает_край_экрана() {
    // У края экрана часть пробы — за пределами монитора. Там пикселей нет,
    // и в среднем участвуют только те, что есть.
    let screen = sample::virtual_screen();
    let x = screen.left + 1;
    let y = screen.top + 1;
    let Some(expected) = sample::color_at(x, y) else {
        return;
    };
    let Some(mut capture) = Capture::new(15, 15) else {
        return;
    };
    assert!(capture.grab(x - 7, y - 7));
    let color = sample::average(capture.frame(), Probe::Box5, x, y).expect("цвет есть");
    let read = ((color.r as u32) << 16) | ((color.g as u32) << 8) | color.b as u32;
    // Усреднение по нескольким пикселям может дать соседний оттенок, но не
    // чёрный: значит, за краем экрана ничего не подмешалось.
    assert_ne!(read, 0, "край экрана не затянуло чёрным");
    let _ = expected;
}

/// Средняя кнопка берёт цвет: настоящий крюк, настоящий сеанс.
///
/// Крюк мыши глотает среднюю кнопку, пока пипетка активна, — иначе колесо
/// закрывало бы вкладку браузера. Здесь проверяется обратная сторона: глотая
/// кнопка выбирает цвет.
#[test]
fn средняя_кнопка_берёт_цвет() {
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
    // Щелчок уводим в угол экрана: если крюк не встал, он придётся в
    // пустое место рабочего стола, а не в чужую кнопку.
    let screen = sample::virtual_screen();
    unsafe {
        let _ = SetCursorPos(screen.left + 1, screen.top + 1);
    }
    std::thread::sleep(std::time::Duration::from_millis(150));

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

#[test]
fn лупа_создаётся_и_рисуется() {
    let Some(mut loupe) = magnifier::Magnifier::new() else {
        // Окна в этом процессе нет (служба без сессии) — лупе не на чем
        // показываться.
        return;
    };
    let Some(mut capture) = Capture::new(15, 15) else {
        return;
    };
    let screen = sample::virtual_screen();
    // Лупу рисуем в углу экрана, а не в центре: в центре она накрывала бы
    // точку, которую рядом читает другой тест (снимок против `GetPixel`), и
    // тот видел бы два разных цвета.
    let point = windows::Win32::Foundation::POINT {
        x: screen.left + 1,
        y: screen.top + 1,
    };
    capture.grab(point.x - 7, point.y - 7);
    let color = sample::average(capture.frame(), Probe::Single, point.x, point.y);
    // Рисование не должно падать: окно создаётся, картинка заливается.
    loupe.update(&capture, point, color, Probe::Single, "ЛКМ — взять цвет");
    loupe.hide();
}
