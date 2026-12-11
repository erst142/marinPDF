//! QR-код для карточки внешнего ресурса.
//!
//! ## Зачем свой модуль, а не картинка
//!
//! Код рисуется прямо в PDF операторами `re`/`f` — прямоугольниками. Растр
//! здесь означал бы: файл картинки на каждый код, вставка в поток содержимого
//! и масштабирование растра вместо вектора. Векторный код печатается одинаково
//! чётко и на экране, и на бумаге, и не занимает в книге ни байта, кроме
//! операторов.
//!
//! ## Тихой зоны
//!
//! Сам крейт `qrcode` тихую зону не рисует: её добавляет тот, кто рисует.
//! Без неё код не читается — рядом с чёрными модулями нужен белый запас в
//! четыре модуля. Здесь она считается вместе с матрицей.

/// Матрица QR-кода.
///
/// Модули идут по строкам, слева направо: модуль `y * width + x`.
#[derive(Debug, Clone)]
pub struct QrMatrix {
    /// Ширина матрицы в модулях.
    pub width: usize,
    /// Модули: `true` — тёмный.
    pub modules: Vec<bool>,
}

impl QrMatrix {
    /// Модуль по координатам. За пределами матрицы — светлый.
    pub fn at(&self, x: usize, y: usize) -> bool {
        if x >= self.width || y >= self.width {
            return false;
        }
        self.modules[y * self.width + x]
    }
}

/// Строит QR-код по строке.
///
/// `None`, если строка не влезает в код: `qrcode` сам выбирает версию по
/// длине, а версии у него конечное число. Слишком длинный адрес — это не
/// повод ронять книгу: карточка просто останется без кода.
pub fn matrix(text: &str) -> Option<QrMatrix> {
    let code = qrcode::QrCode::new(text.as_bytes()).ok()?;
    let width = code.width();
    let modules = code
        .to_colors()
        .into_iter()
        .map(|color| matches!(color, qrcode::Color::Dark))
        .collect();
    Some(QrMatrix { width, modules })
}

/// Тихая зона в модулях.
///
/// Четыре модуля — то, что требует стандарт: без них сканер не находит код.
pub const QUIET_ZONE: usize = 4;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn код_строится_и_имеет_квадратную_матрицу() {
        let matrix = matrix("https://example.org/track.mp3").expect("код должен построиться");
        assert!(matrix.width >= 21, "код слишком мал: {}", matrix.width);
        assert_eq!(matrix.modules.len(), matrix.width * matrix.width);
        // Внутри кода есть и тёмные, и светлые модули — иначе это не код.
        assert!(matrix.modules.iter().any(|module| *module));
        assert!(matrix.modules.iter().any(|module| !*module));
    }

    #[test]
    fn слишком_длинная_строка_даёт_пусто_а_не_ошибку() {
        let long = "x".repeat(8000);
        assert!(matrix(&long).is_none());
    }

    #[test]
    fn пустая_строка_не_ломает_разборку() {
        // Пустой адрес код не кодирует, но и падать не должен.
        let _ = matrix("");
    }
}
