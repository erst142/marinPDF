//! Растр между процессами: именованная секция общей памяти.
//!
//! Как и [`super::proto`], файл компилируется дважды — в ядре и в посреднике.
//! Зависимость ровно одна: крейт `windows`.
//!
//! ## Почему не труба
//!
//! Лист A4 в 600 dpi в цвете — это около ста мегабайт. Через трубу такой
//! объём идёт двумя копиями (запись в буфер ядра и чтение из него) плюс
//! накладные расходы на кадрирование; в JSON с base64 к этому добавились бы
//! ещё треть объёма и полное перекодирование на обеих сторонах. Секция общей
//! памяти отображается в оба адресных пространства и стоит одного `memcpy` на
//! приёмной стороне — а он всё равно нужен, чтобы отпустить посредника.
//!
//! ## Пространство имён
//!
//! Имя начинается с `Local\` — это пространство имён текущего сеанса входа.
//! Глобальное (`Global\`) потребовало бы права `SeCreateGlobalPrivilege` и
//! сделало бы секцию видимой другим пользователям машины; здесь ни то, ни
//! другое не нужно. Права по умолчанию дают доступ только владельцу.
//!
//! ## Время жизни
//!
//! Объект-секция живёт, пока на него есть хоть один дескриптор. Поэтому
//! порядок такой: посредник создаёт секцию и **держит** её, пока ядро не
//! подтвердит приём ([`super::proto::Command::Ack`]). Если посредник в этот
//! момент рухнет, уже открытое ядром отображение останется целым — счётчик
//! ссылок ведёт система, а не процесс.

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, FILE_MAP_READ,
    FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE,
};

use crate::error::{AppError, AppResult};

/// Отображённый в память кусок, общий для двух процессов.
pub struct Section {
    handle: HANDLE,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    len: usize,
}

// Секция — это дескриптор и адрес; передавать её между потоками безопасно,
// синхронизацию обеспечивает протокол (пока не пришло подтверждение, вторая
// сторона к памяти не притрагивается).
unsafe impl Send for Section {}

impl Section {
    /// Придумывает имя, уникальное для процесса и порядкового номера листа.
    pub fn name_for(seq: u32) -> String {
        format!("Local\\marinpdf-twain-{}-{seq}", std::process::id())
    }

    /// Создаёт секцию и отображает её на запись.
    pub fn create(name: &str, len: usize) -> AppResult<Section> {
        if len == 0 {
            return Err(AppError::msg("Пустой лист передавать нечем"));
        }
        let wide = wide(name);
        let size = len as u64;
        let handle = unsafe {
            CreateFileMappingW(
                // Дескриптор файла не нужен: страничный файл системы и есть
                // хранилище для безымянного отображения.
                HANDLE::default(),
                None,
                PAGE_READWRITE,
                (size >> 32) as u32,
                (size & 0xffff_ffff) as u32,
                PCWSTR(wide.as_ptr()),
            )
        }
        .map_err(|e| {
            AppError::msg(format!(
                "Не удалось выделить общую память под лист ({} МиБ): {e}",
                len / (1024 * 1024)
            ))
        })?;

        let view = unsafe { MapViewOfFile(handle, FILE_MAP_WRITE, 0, 0, len) };
        if view.Value.is_null() {
            let error = windows::core::Error::from_thread();
            unsafe { let _ = CloseHandle(handle); }
            return Err(AppError::msg(format!(
                "Не удалось отобразить лист в память ({} МиБ): {error}. \
                 В 32-разрядном процессе непрерывный блок такого размера может не найтись — \
                 попробуйте меньшее разрешение.",
                len / (1024 * 1024)
            )));
        }

        Ok(Section { handle, view, len })
    }

    /// Открывает уже созданную секцию на чтение.
    pub fn open(name: &str, len: usize) -> AppResult<Section> {
        if len == 0 {
            return Err(AppError::msg("Пустой лист принимать нечем"));
        }
        let wide = wide(name);
        let handle = unsafe { OpenFileMappingW(FILE_MAP_READ.0, false, PCWSTR(wide.as_ptr())) }
            .map_err(|e| {
                AppError::msg(format!("Общая память с листом недоступна: {e}"))
            })?;

        let view = unsafe { MapViewOfFile(handle, FILE_MAP_READ, 0, 0, len) };
        if view.Value.is_null() {
            let error = windows::core::Error::from_thread();
            unsafe { let _ = CloseHandle(handle); }
            return Err(AppError::msg(format!(
                "Не удалось прочитать лист из общей памяти: {error}"
            )));
        }

        Ok(Section { handle, view, len })
    }

    pub fn bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.view.Value as *const u8, self.len) }
    }

    pub fn bytes_mut(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.view.Value as *mut u8, self.len) }
    }
}

impl Drop for Section {
    fn drop(&mut self) {
        unsafe {
            let _ = UnmapViewOfFile(self.view);
            let _ = CloseHandle(self.handle);
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Внутри одного процесса секция работает так же, как между двумя, —
    /// система различает только дескрипторы, а не их владельцев.
    #[test]
    fn what_one_side_writes_the_other_reads() {
        let name = Section::name_for(u32::MAX);
        let mut writer = Section::create(&name, 4096).expect("создать секцию");
        writer.bytes_mut()[..5].copy_from_slice(b"C\xc3\xa9\xd0\x9b");
        writer.bytes_mut()[4095] = 0xAB;

        let reader = Section::open(&name, 4096).expect("открыть секцию");
        assert_eq!(&reader.bytes()[..5], b"C\xc3\xa9\xd0\x9b");
        assert_eq!(reader.bytes()[4095], 0xAB, "последний байт тоже отображён");
    }

    /// Закрытая секция исчезает: имя освобождается для следующего листа.
    #[test]
    fn a_section_disappears_with_its_last_handle() {
        let name = Section::name_for(u32::MAX - 1);
        {
            let _writer = Section::create(&name, 64).expect("создать секцию");
            assert!(Section::open(&name, 64).is_ok(), "пока жива — открывается");
        }
        assert!(
            Section::open(&name, 64).is_err(),
            "после закрытия имя не должно открываться"
        );
    }

    #[test]
    fn an_empty_section_is_refused() {
        assert!(Section::create(&Section::name_for(0), 0).is_err());
    }
}
