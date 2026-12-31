//! Обновление с GitHub по-настоящему: спрашиваем сервер.
//!
//! Тест рабочий, но требует интернета, поэтому помечен как `ignored`: его
//! запускают вручную, когда сеть есть. Проверяет то, чего не проверяют
//! модульные тесты: что ответ сервера разбирается по-настоящему и что
//! установщик в релизе лежит под тем именем, которое ищет ядро.

use marinpdf_lib::update;

#[test]
#[ignore = "нужен интернет"]
fn the_latest_release_is_read() {
    let info = tauri::async_runtime::block_on(update::check()).expect("релиз прочитан");
    assert!(!info.current.is_empty(), "версия программы");
    assert!(!info.latest.is_empty(), "версия релиза");
    assert!(
        info.url.starts_with("https://github.com/erst142/marinPDF"),
        "страница релиза: {}",
        info.url
    );
    if let Some(name) = &info.installer {
        assert!(name.ends_with("-setup.exe"), "установщик: {name}");
    }
    // Ссылка на установщик — с GitHub, и только с GitHub.
    if let Ok(url) = tauri::async_runtime::block_on(update::installer_url()) {
        assert!(url.starts_with("https://github.com/"), "ссылка: {url}");
    }
}

/// Закачка установщика по-настоящему: файл приходит с GitHub, его размер
/// совпадает с тем, что GitHub сообщил в релизе, а сам файл — программа
/// Windows.
///
/// Файл остаётся в рабочей папке (`%TEMP%\marinPDF-update`) — его можно
/// запустить и посмотреть, что установщик рабочий.
#[test]
#[ignore = "нужен интернет"]
fn the_installer_is_downloaded() {
    let info = tauri::async_runtime::block_on(update::check()).expect("релиз прочитан");
    let url = tauri::async_runtime::block_on(update::installer_url()).expect("ссылка на установщик");
    let path = tauri::async_runtime::block_on(update::download(&url)).expect("установщик скачан");
    let size = std::fs::metadata(&path).expect("файл на месте").len();
    println!("УСТАНОВЩИК {} {size} Б", path.display());
    if let Some(expected) = info.size {
        assert_eq!(size, expected, "размер совпал с тем, что GitHub сообщил");
    }
    // Настоящая программа Windows начинается с «MZ».
    let head = std::fs::read(&path).expect("файл читается");
    assert!(head.len() > 2, "файл не пустой");
    assert_eq!(&head[..2], b"MZ", "файл — программа Windows");
    // Откуда файл пришёл на самом деле: GitHub отдаёт вложение из своего
    // хранилища, и адрес при этом меняется. Клиент и запрос живут внутри
    // одного асинхронного блока: сеть без работающего рантайма не живёт.
    let (host, final_url) = tauri::async_runtime::block_on(async {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .expect("клиент собран");
        let answer = client.get(&url).send().await.expect("ответ получен");
        (
            answer.url().host_str().unwrap_or_default().to_string(),
            answer.url().to_string(),
        )
    });
    println!("АДРЕС_ПОСЛЕ_ПЕРЕНАПРАВЛЕНИЙ {final_url}");
    assert!(
        host.ends_with("github.com") || host.ends_with("githubusercontent.com"),
        "файл пришёл с GitHub: {host}"
    );
}
