//! Ключи облачных служб на диске.
//!
//! До этого ключ лежал в `localStorage` открытым текстом — и в самом файле
//! настроек интерфейса честно об этом написано. Раз уж реестр моделей
//! переезжает в ядро, ключ шифруется здесь же: DPAPI привязывает его к учётной
//! записи пользователя, и унесённый файл реестра на другой машине не
//! расшифровывается.
//!
//! Это не хранилище секретов и не заменяет его. Процесс, работающий от того же
//! пользователя, расшифрует ключ так же легко, как мы. Но «скопировал файл —
//! получил ключ» такой защитой закрывается, а это самый вероятный способ его
//! потерять.
//!
//! ## Память выходного блока — чужая
//!
//! `CryptProtectData` выделяет буфер через `LocalAlloc`, и освободить его
//! обязаны мы. Пропущенный `LocalFree` — не просто утечка: блоки эти живут до
//! конца процесса, а реестр перечитывается при каждом открытии окна.

#[cfg(windows)]
mod windows_impl {
    use base64::Engine;
    // `LocalFree` объявлена в `Foundation`, а не в `System::Memory`, куда за
    // ней идёшь по памяти о паре `LocalAlloc`/`LocalFree`.
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPT_INTEGER_BLOB,
    };

    /// Владелец блока, выданного `CryptProtectData`. Освобождение в `Drop`,
    /// а не в благополучной ветви: так это работает и после ошибки разбора.
    struct OutBlob(CRYPT_INTEGER_BLOB);

    impl OutBlob {
        fn bytes(&self) -> &[u8] {
            if self.0.pbData.is_null() {
                return &[];
            }
            unsafe { std::slice::from_raw_parts(self.0.pbData, self.0.cbData as usize) }
        }
    }

    impl Drop for OutBlob {
        fn drop(&mut self) {
            if !self.0.pbData.is_null() {
                unsafe {
                    let _ = LocalFree(Some(HLOCAL(self.0.pbData as *mut _)));
                }
            }
        }
    }

    fn blob(data: &[u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB {
            cbData: data.len() as u32,
            // Указатель одалживается на время одного вызова: сама структура
            // ничем не владеет и ничего не освобождает.
            pbData: data.as_ptr() as *mut u8,
        }
    }

    pub fn protect(plain: &str) -> Option<String> {
        let input = blob(plain.as_bytes());
        let mut output = OutBlob(CRYPT_INTEGER_BLOB::default());
        unsafe {
            CryptProtectData(&input, None, None, None, None, 0, &mut output.0).ok()?;
        }
        Some(base64::engine::general_purpose::STANDARD.encode(output.bytes()))
    }

    pub fn unprotect(sealed: &str) -> Option<String> {
        let raw = base64::engine::general_purpose::STANDARD.decode(sealed).ok()?;
        let input = blob(&raw);
        let mut output = OutBlob(CRYPT_INTEGER_BLOB::default());
        unsafe {
            CryptUnprotectData(&input, None, None, None, None, 0, &mut output.0).ok()?;
        }
        String::from_utf8(output.bytes().to_vec()).ok()
    }
}

#[cfg(windows)]
pub use windows_impl::{protect, unprotect};

/// На прочих системах DPAPI нет. Пока приложение только под Windows, эта ветвь
/// существует ради тестов логики без Windows SDK — и она честно ничего не
/// шифрует, поэтому за её пределы ключ не уходит.
#[cfg(not(windows))]
pub fn protect(plain: &str) -> Option<String> {
    let _ = plain;
    None
}

#[cfg(not(windows))]
pub fn unprotect(sealed: &str) -> Option<String> {
    let _ = sealed;
    None
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn a_key_survives_the_round_trip() {
        let sealed = protect("api-ключ-с-кириллицей").expect("DPAPI недоступен");
        assert_ne!(sealed, "api-ключ-с-кириллицей");
        assert_eq!(unprotect(&sealed).as_deref(), Some("api-ключ-с-кириллицей"));
    }

    #[test]
    fn garbage_does_not_decrypt_into_something() {
        // Испорченный реестр не должен превращаться в мусорный ключ, который
        // потом уедет в чужую службу.
        assert!(unprotect("не base64 вовсе").is_none());
        assert!(unprotect("AAAAAAAAAAAAAAAAAAAAAA==").is_none());
    }
}
