//! Модель книги: то, что получилось из файла, до вёрстки.
//!
//! Формат файла и модель разные вещи: FB2 приносит разделы и стили, EPUB —
//! главы XHTML, MOBI — HTML-тело, комиксы — картинки. Всё это сводится к
//! трём сущностям: книга состоит из глав, глава — из блоков, блок — из
//! прогонов текста с начертанием.
//!
//! Модель намеренно бедная: ни колонтитулов, ни сносок, ни ссылок. Всё
//! остальное — дело вёрстки ([`super::render`]), и то, чего модель не знает,
//! в неё не попадает.

/// Книга целиком.
#[derive(Debug, Clone, Default)]
pub struct Book {
    /// Заголовок из метаданных файла.
    pub title: Option<String>,
    /// Автор из метаданных файла.
    pub author: Option<String>,
    /// Главы в порядке чтения.
    pub chapters: Vec<Chapter>,
    /// На что книга ссылается вовне: картинки и медиа по чужим адресам.
    ///
    /// Список собирается при разборе, ничего не скачивается: сеть трогается
    /// только по согласию человека (см. [`super::external`]).
    pub external: Vec<super::external::External>,
    /// Замечания к разбору: что в книге разобрать не удалось.
    ///
    /// Книга приходит из чужого файла, и в ней встречается всякое:
    /// незакрытые иллюстрации, битые ссылки. Разбор при этом продолжается,
    /// но человек должен знать, что часть оформления могла потеряться.
    pub notes: Vec<String>,
}

/// Глава: то, что открывается с новой страницы.
#[derive(Debug, Clone, Default)]
pub struct Chapter {
    /// Заголовок главы, если он был в файле.
    pub title: Option<String>,
    /// Содержимое главы.
    pub blocks: Vec<Block>,
}

/// Блок содержимого.
#[derive(Debug, Clone)]
pub enum Block {
    /// Заголовок: уровень от 1 (глава) до 6.
    Heading { level: u8, runs: Vec<Run> },
    /// Обычный абзац.
    Paragraph { runs: Vec<Run> },
    /// Цитата: набор с отступом, как в книге.
    Quote { runs: Vec<Run> },
    /// Иллюстрация. Байты — готовый файл (JPEG, PNG), без обёртки.
    Image { data: Vec<u8> },
    /// Разделитель: горизонтальная линия.
    Separator,
    /// Медиа, которое PDF не умеет показывать: звук, видео или встроенная
    /// страница.
    ///
    /// В книге это обычно ссылка на файл рядом с текстом, а в PDF такой файл
    /// положить некуда. Поэтому на его месте рисуется карточка: QR-код с
    /// адресом (если адрес внешний) либо подсказка с именем файла.
    Media {
        kind: MediaKind,
        /// Внешний адрес, если он есть: на него и указывает QR-код.
        url: Option<String>,
        /// Имя файла внутри книги: «звук.mp3».
        name: Option<String>,
        /// Подпись из разметки: заголовок или `title`.
        title: Option<String>,
    },
}

/// Что за медиа стоит в книге.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    /// `<audio>` — звук.
    Audio,
    /// `<video>` — видео.
    Video,
    /// `<iframe>` — встроенная страница.
    Frame,
    /// Ссылка из текста книги на внешний адрес.
    ///
    /// В книге встречаются адреса картинок, которые лежат вовне: в PDF такой
    /// картинки нет. На месте адреса встаёт карточка — QR-код с адресом и
    /// PDF-аннотация, по которой можно перейти мышью.
    Link,
}

impl MediaKind {
    /// Как вид медиа называется человеку.
    pub fn label(self) -> &'static str {
        match self {
            MediaKind::Audio => "Звук",
            MediaKind::Video => "Видео",
            MediaKind::Frame => "Встроенная страница",
            MediaKind::Link => "Ссылка",
        }
    }

    /// Вид медиа по имени тега.
    pub fn by_tag(tag: &str) -> Option<MediaKind> {
        match tag {
            "audio" => Some(MediaKind::Audio),
            "video" => Some(MediaKind::Video),
            "iframe" => Some(MediaKind::Frame),
            _ => None,
        }
    }
}

/// Прогон текста: слова с одним начертанием.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Run {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
}

impl Run {
    /// Прогон обычным начертанием.
    pub fn plain(text: impl Into<String>) -> Run {
        Run {
            text: text.into(),
            bold: false,
            italic: false,
        }
    }
}

/// Номер начертания: 0 — обычное, 1 — жирное, 2 — курсив, 3 — оба сразу.
pub fn style_index(bold: bool, italic: bool) -> usize {
    usize::from(bold) | (usize::from(italic) << 1)
}

impl Book {
    /// Весь текст книги одной строкой.
    ///
    /// Нужен, чтобы выбрать шрифт, покрывающий все глифы: гарнитура, в которой
    /// нет иероглифа, нарисовала бы вместо него прямоугольник. Текст книги
    /// целиком в памяти — книги это десятки мегабайт текста, не файлов.
    pub fn plain_text(&self) -> String {
        let mut out = String::new();
        for chapter in &self.chapters {
            if let Some(title) = &chapter.title {
                out.push_str(title);
                out.push('\n');
            }
            for block in &chapter.blocks {
                match block {
                    Block::Heading { runs, .. } | Block::Paragraph { runs } | Block::Quote { runs } => {
                        for run in runs {
                            out.push_str(&run.text);
                        }
                        out.push('\n');
                    }
                    Block::Image { .. } | Block::Separator => {}
                    Block::Media {
                        url,
                        name,
                        title,
                        ..
                    } => {
                        // Подпись карточки тоже набирается шрифтом книги: без
                        // этих знаков в шрифте они вышли бы пустыми
                        // прямоугольниками.
                        if let Some(title) = title {
                            out.push_str(title);
                            out.push('\n');
                        }
                        if let Some(name) = name {
                            out.push_str(name);
                            out.push('\n');
                        }
                        if let Some(url) = url {
                            out.push_str(url);
                            out.push('\n');
                        }
                    }
                }
            }
        }
        out
    }

    /// Пустая ли книга: ни одного блока с текстом.
    pub fn is_empty(&self) -> bool {
        self.chapters.iter().all(|chapter| {
            chapter.blocks.iter().all(|block| match block {
                Block::Heading { runs, .. } | Block::Paragraph { runs } | Block::Quote { runs } => {
                    runs.iter().all(|run| run.text.trim().is_empty())
                }
                Block::Image { .. } => false,
                Block::Separator => true,
                // Медиа — не пустота: на его месте будет карточка.
                Block::Media { .. } => false,
            })
        })
    }

    /// Число глав — по нему открытие книги показывает ход работы.
    pub fn chapter_count(&self) -> usize {
        self.chapters.len()
    }
}
