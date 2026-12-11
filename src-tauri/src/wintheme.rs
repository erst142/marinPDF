//! Оформление Windows: тёмная или светлая тема и цвет акцента.
//!
//! Интерфейс умеет следовать за системой: тема берётся из
//! `AppsUseLightTheme`, акцент — из `AccentColor` раздела DWM. Оба значения
//! читаются реестром.
//!
//! Реестр читается через `reg query` — приём, принятый во всём проекте
//! (см. `ops::office`): отдельный крейт ради двух значений не нужен, а
//! `reg.exe` есть в любой Windows. Имена значений не локализованы, поэтому
//! разбор строки надёжен.
//!
//! Всё, что не удалось прочесть, — это «не знаю»: команда отдаёт `None`, и
//! интерфейс остаётся на своём цвете. Молчаливый откат на чужой оттенок
//! хуже, чем честное «не нашлось».

use serde::Serialize;

use crate::util;

/// Что Windows знает о своём оформлении.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemTheme {
    /// `light` или `dark` — как выглядят приложения в Windows.
    pub theme: String,
    /// Акцент Windows в виде `#rrggbb`; `None`, если прочесть не удалось.
    pub accent: Option<String>,
}

/// Тема и акцент системы.
pub fn system_theme() -> SystemTheme {
    SystemTheme {
        theme: theme().unwrap_or_else(|| "dark".to_string()),
        accent: accent(),
    }
}

/// Размер системного курсора Windows в точках.
///
/// `CursorBaseSize` — то, что человек выбрал в «Параметры → Специальные
/// возможности → Курсор»: 32 — обычный, до 256 — крупный. Свои курсоры
/// приложения рисует в этом же размере, иначе на крупном системном курсоре
/// стрелка мельчит.
pub fn system_cursor_size() -> u32 {
    registry_dword(r"HKCU\Control Panel\Cursors", "CursorBaseSize")
        .unwrap_or(32)
        .clamp(16, 256)
}

/// Светлая ли тема у приложений Windows.
fn theme() -> Option<String> {
    let value = registry_dword(
        r"HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
        "AppsUseLightTheme",
    )?;
    Some(if value == 0 { "dark" } else { "light" }.to_string())
}

/// Акцент Windows как `#rrggbb`.
///
/// В реестре он лежит числом `COLORREF`: байты идут в порядке BGR, а человек
/// привык к RGB. Поэтому каналы меняются местами, иначе синий стал бы
/// оранжевым.
fn accent() -> Option<String> {
    let value = registry_dword(r"HKCU\Software\Microsoft\Windows\DWM", "AccentColor")?;
    let red = value & 0xff;
    let green = (value >> 8) & 0xff;
    let blue = (value >> 16) & 0xff;
    if red == 0 && green == 0 && blue == 0 {
        return None;
    }
    Some(format!("#{red:02x}{green:02x}{blue:02x}"))
}

/// Значение реестра типа `REG_DWORD`.
///
/// `reg query` печатает строку вида `    AccentColor    REG_DWORD    0x2d7dd9`:
/// имя значения, тип и данные. Тип нужен, чтобы отсеять одноимённые строки
/// (`REG_SZ`), а данные разбираются как шестнадцатеричное число.
#[cfg(windows)]
fn registry_dword(key: &str, value: &str) -> Option<u32> {
    let output = util::quiet_command("reg")
        .args(["query", key, "/v", value])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let dump = String::from_utf8_lossy(&output.stdout);
    for line in dump.lines() {
        let mut parts = line.split_whitespace();
        if parts.next() != Some(value) {
            continue;
        }
        if parts.next() != Some("REG_DWORD") {
            return None;
        }
        let data = parts.next()?.trim_start_matches("0x");
        return u32::from_str_radix(data, 16).ok();
    }
    None
}

/// Вне Windows оформления системы нет.
#[cfg(not(windows))]
fn registry_dword(_key: &str, _value: &str) -> Option<u32> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_accent_is_written_in_the_usual_order() {
        // COLORREF 0x00BBGGRR: синий в старшем байте.
        let value = 0x00d9_7d_2d_u32;
        let red = value & 0xff;
        let green = (value >> 8) & 0xff;
        let blue = (value >> 16) & 0xff;
        assert_eq!((red, green, blue), (0x2d, 0x7d, 0xd9));
    }

    #[test]
    fn a_missing_value_is_not_an_error() {
        // Ключа может не быть — это «не знаю», а не поломка.
        assert!(registry_dword(r"HKCU\Software\marinPDF\nothing", "Nothing").is_none());
    }
}
