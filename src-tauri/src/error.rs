//! Единый тип ошибки для всего backend-а.
//!
//! Все команды Tauri возвращают `AppResult<T>`; ошибка сериализуется в обычную
//! строку, поэтому на стороне TypeScript её достаточно поймать через try/catch.

use std::fmt::Display;

pub type AppResult<T> = Result<T, AppError>;

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("Структура PDF повреждена или не поддерживается: {0}")]
    Pdf(#[from] lopdf::Error),

    #[error("Движок PDFium: {0}")]
    Pdfium(String),

    #[error("Файловая система: {0}")]
    Io(#[from] std::io::Error),

    #[error("Обработка изображения: {0}")]
    Image(#[from] image::ImageError),

    #[error("Упаковка документа: {0}")]
    Zip(String),

    #[error("Требуется пароль для открытия документа")]
    PasswordRequired,

    #[error("Неверный пароль")]
    WrongPassword,

    #[error("Внешний инструмент не найден: {0}")]
    ToolMissing(String),

    /// Документ нельзя разобрать целиком: он распаковывается в слишком
    /// большой объём объектов. Смотреть его можно, править — нет.
    #[error("Документ слишком тяжёлый для разбора: {0}")]
    TooHeavy(String),

    /// Человек остановил операцию сам: не сбой, а штатный исход. Интерфейс
    /// показывает его спокойно, без красного уведомления об ошибке.
    #[error("Операция остановлена")]
    Cancelled,

    #[error("{0}")]
    Msg(String),
}

impl AppError {
    pub fn msg(text: impl Display) -> Self {
        AppError::Msg(text.to_string())
    }

    /// Машиночитаемый код — фронтенд использует его, чтобы, например, показать
    /// диалог ввода пароля вместо общего сообщения об ошибке.
    pub fn code(&self) -> &'static str {
        match self {
            AppError::Pdf(_) => "PDF_STRUCTURE",
            AppError::Pdfium(_) => "PDFIUM",
            AppError::Io(_) => "IO",
            AppError::Image(_) => "IMAGE",
            AppError::Zip(_) => "ZIP",
            AppError::PasswordRequired => "PASSWORD_REQUIRED",
            AppError::WrongPassword => "WRONG_PASSWORD",
            AppError::ToolMissing(_) => "TOOL_MISSING",
            AppError::TooHeavy(_) => "TOO_HEAVY",
            AppError::Cancelled => "CANCELLED",
            AppError::Msg(_) => "GENERIC",
        }
    }
}

impl From<pdfium_render::prelude::PdfiumError> for AppError {
    fn from(value: pdfium_render::prelude::PdfiumError) -> Self {
        use pdfium_render::prelude::{PdfiumError, PdfiumInternalError};
        match &value {
            PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::PasswordError) => {
                AppError::WrongPassword
            }
            _ => AppError::Pdfium(value.to_string()),
        }
    }
}

impl From<serde_json::Error> for AppError {
    fn from(value: serde_json::Error) -> Self {
        AppError::Msg(format!("Ошибка формата JSON: {value}"))
    }
}

impl From<zip::result::ZipError> for AppError {
    fn from(value: zip::result::ZipError) -> Self {
        AppError::Zip(value.to_string())
    }
}

/// Сериализуем как объект `{ code, message }`, чтобы фронтенд мог различать
/// сценарии, не разбирая текст сообщения регулярками.
impl serde::Serialize for AppError {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut st = serializer.serialize_struct("AppError", 2)?;
        st.serialize_field("code", self.code())?;
        st.serialize_field("message", &self.to_string())?;
        st.end()
    }
}

#[macro_export]
macro_rules! bail {
    ($($arg:tt)*) => {
        return Err($crate::error::AppError::Msg(format!($($arg)*)))
    };
}
