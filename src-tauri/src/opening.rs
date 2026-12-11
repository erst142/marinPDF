//! Файлы, пришедшие извне: очередь на открытие.
//!
//! ## Почему очередь, а не событие
//!
//! Проводник Windows при выборе нескольких файлов запускает программу **по
//! разу на каждый файл**: первый запуск поднимает приложение с одним файлом,
//! остальные копии передают свои аргументы уже запущенной через плагин
//! «один экземпляр». Передача идёт событием — и вот тут оно пропадало.
//!
//! Приложение в этот момент ещё грузится: окно открылось, а интерфейс на
//! событие не подписан. Событие уходит в пустоту, второй копии после
//! передачи остаётся только закрыться — и файл терялся навсегда. Открывался
//! только первый: остальные выбрали в проводнике, а вкладка была одна.
//!
//! Очередь переживает этот момент. Файл попадает в неё сразу, как только
//! ядро о нём узнало, и ждёт, пока интерфейс её заберёт. Событие после этого
//! нужно только как сигнал: «появились файлы, забери очередь».
//!
//! ## Кто сюда кладёт
//!
//! - аргументы запуска: `marinpdf.exe файл.pdf`;
//! - вторая копия приложения — через плагин «один экземпляр»;
//! - печать и конвертация из проводника — мимо: у них своя дорога и своя
//!   жизнь, окна они не поднимают.
//!
//! Брошенные в окно файлы сюда не попадают: перетаскивание обрабатывает
//! интерфейс (`App.tsx`), и к моменту, когда он готов, ничего ждать не надо.

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use crate::util;

/// Отбирает из аргументов запуска то, что похоже на открываемый файл.
///
/// Всё, что начинается с дефиса, — ключи: их подмешивают и система, и сам
/// WebView2 в режиме разработки. Остальное проверяем на существование, потому
/// что аргументом может прилететь что угодно.
pub fn files_from_args<I: IntoIterator<Item = String>>(args: I) -> Vec<String> {
    args.into_iter()
        .filter(|arg| !arg.starts_with('-'))
        .map(PathBuf::from)
        .filter(|path| path.is_file())
        .map(|path| util::path_str(&path))
        .collect()
}

/// Файлы, ожидающие открытия.
///
/// Отдельная структура, а не только глобальная переменная: так очередь можно
/// проверить тестом, не трогая состояние процесса.
#[derive(Default)]
pub struct Queue {
    files: Mutex<Vec<String>>,
}

impl Queue {
    /// Кладёт файлы в очередь.
    ///
    /// Повтор того же пути игнорируется: один и тот же файл, пришедший
    /// дважды, двумя вкладками не открывается.
    pub fn push(&self, paths: impl IntoIterator<Item = String>) {
        let mut files = self.files.lock().unwrap_or_else(|error| error.into_inner());
        for path in paths {
            if !files.contains(&path) {
                files.push(path);
            }
        }
    }

    /// Забирает файлы и очищает очередь.
    ///
    /// Забрать — значит открыть: второй раз тот же файл не нужен.
    pub fn take(&self) -> Vec<String> {
        let mut files = self.files.lock().unwrap_or_else(|error| error.into_inner());
        std::mem::take(&mut *files)
    }
}

/// Очередь на весь процесс: файлы приходят из разных потоков — из обработчика
/// «одного экземпляра» и из команды интерфейса.
static QUEUE: OnceLock<Queue> = OnceLock::new();

/// Кладёт файлы в очередь на открытие.
pub fn queue(paths: impl IntoIterator<Item = String>) {
    QUEUE.get_or_init(Queue::default).push(paths);
}

/// Забирает файлы из очереди: они ждали, пока интерфейс будет готов.
pub fn take() -> Vec<String> {
    QUEUE.get_or_init(Queue::default).take()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ключи_и_несуществующие_файлы_не_считаются_файлами() {
        // Сам тестовый двоник — заведомо существующий файл.
        let exe = util::path_str(&std::env::current_exe().unwrap());
        let files = files_from_args([
            "--print".to_string(),
            exe.clone(),
            "нет-такого-файла.pdf".to_string(),
        ]);

        assert_eq!(files, vec![exe]);
    }

    #[test]
    fn файлы_берутся_в_том_же_порядке_в_каком_клались() {
        let queue = Queue::default();
        queue.push(["first.pdf".to_string(), "second.pdf".to_string()]);

        assert_eq!(queue.take(), vec!["first.pdf".to_string(), "second.pdf".to_string()]);
    }

    #[test]
    fn очередь_опустошается_после_забора() {
        let queue = Queue::default();
        queue.push(["first.pdf".to_string()]);

        assert_eq!(queue.take().len(), 1);
        assert!(queue.take().is_empty());
    }

    #[test]
    fn один_и_тот_же_файл_не_открывается_дважды() {
        let queue = Queue::default();
        queue.push(["first.pdf".to_string()]);
        queue.push(["first.pdf".to_string()]);

        assert_eq!(queue.take(), vec!["first.pdf".to_string()]);
    }

    #[test]
    fn файл_пришедший_дважды_открывается_один_раз_но_не_теряется() {
        let queue = Queue::default();
        queue.push(["first.pdf".to_string()]);
        // Файл забрали, открыли, и он пришёл снова — вкладка должна быть
        // вторая: запрет на повтор действует только внутри очереди.
        assert_eq!(queue.take().len(), 1);
        queue.push(["first.pdf".to_string()]);

        assert_eq!(queue.take().len(), 1);
    }
}
