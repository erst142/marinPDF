//! Ошибка посредника.
//!
//! Заглушка, повторяющая ту часть `crate::error` из ядра, которой пользуются
//! общие модули протокола: `AppResult`, `AppError::msg` и вывод текста.
//! Настоящий тип ядра тянет за собой `lopdf`, PDFium, `image` с кодеками и
//! `zip` — всё то, чего в 32-разрядном спутнике быть не должно.
//!
//! Именно поэтому подключённые через `#[path]` файлы пишут
//! `use crate::error::{AppError, AppResult}`: в каждом из двух пакетов
//! `crate::error` — свой, а исходник один и тот же.

use std::fmt::Display;

pub type AppResult<T> = Result<T, AppError>;

#[derive(Debug)]
pub enum AppError {
    Msg(String),
}

impl AppError {
    pub fn msg(text: impl Display) -> Self {
        AppError::Msg(text.to_string())
    }
}

impl Display for AppError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AppError::Msg(text) => f.write_str(text),
        }
    }
}

impl std::error::Error for AppError {}

impl From<std::io::Error> for AppError {
    fn from(value: std::io::Error) -> Self {
        AppError::Msg(format!("Файловая система: {value}"))
    }
}
