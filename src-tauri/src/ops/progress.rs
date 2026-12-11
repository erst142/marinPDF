//! Ход работы операций над страницами.
//!
//! Операции в этом дереве не знают про Tauri: они сообщают только факты —
//! «сделано столько-то из стольких». Как это называется в интерфейсе и кто
//! слушает, решает слой команд: он подставляет приёмника на время операции и
//! добавляет своё имя.
//!
//! ## Почему приёмник живёт в потоке
//!
//! Команда выполняет операцию в фоновом пуле (`spawn_blocking`), и каждый
//! вызов там — свой поток. Приёмник и живёт в потоке операции: он ставится
//! перед вызовом и снимается после, а чужой поток (пакетная обработка
//! раскидывает файлы по rayon) приёмника не видит вовсе — и правильно: там
//! свой ход работы, по файлам и шагам.
//!
//! ## Почему «сделано», а не «сейчас делается»
//!
//! Счётчик показывает, сколько работы позади. Страница, которую операция
//! обрабатывает сейчас, идёт отдельным полем: она может повторяться (две
//! страницы подряд — одна и та же), и счётчик «позади» от этого не
//! перескакивает.

use std::cell::RefCell;
use std::rc::Rc;

/// Что операция сообщила о ходе работы.
#[derive(Debug, Clone, Copy)]
pub enum Step {
    /// Сделано `done` единиц работы из `total`.
    Done {
        done: u32,
        total: u32,
    },
    /// Готова страница `page`; всего готово `done` страниц из `total`.
    Page {
        done: u32,
        total: u32,
        page: u32,
    },
    /// Единицы работы, у которых операция знает своё имя: «изображений».
    ///
    /// Нужно там, где одна операция считает разное: сжатие сначала обходит
    /// страницы, а потом пережимает картинки, и подпись «страниц» во втором
    /// случае была бы враньём.
    Named {
        done: u32,
        total: u32,
        unit: &'static str,
    },
    /// Единицы работы кончились, идёт запись готового файла.
    Writing,
}

/// Приёмник отчётов: операция зовёт его, слой команд — слушает.
pub type Sink = Rc<dyn Fn(Step)>;

/// Приёмник, пока его не сняли.
///
/// Снимается сам, когда операция закончилась, — даже если она упала.
pub struct Scope {
    previous: Option<Sink>,
}

impl Scope {
    /// Подставить приёмника на время операции.
    pub fn new(sink: Sink) -> Scope {
        let previous = SINK.with(|slot| slot.borrow_mut().replace(sink));
        Scope { previous }
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        let previous = self.previous.take();
        SINK.with(|slot| *slot.borrow_mut() = previous);
    }
}

thread_local! {
    static SINK: RefCell<Option<Sink>> = const { RefCell::new(None) };
}

/// Сообщить о ходе работы. Без приёмника — ничего не делает.
pub fn report(step: Step) {
    // Приёмник достаётся из ячейки до вызова: он и сам может зайти в
    // `report` (через перезапись файла), и падение внутри него не должно
    // оставлять ячейку занятой.
    let sink = SINK.with(|slot| slot.borrow().clone());
    if let Some(sink) = sink {
        sink(step);
    }
}

/// Сообщить, что очередная страница готова.
///
/// `done` — сколько страниц готово (включая эту), `page` — номер страницы
/// в документе, с единицы.
pub fn page(done: u32, total: u32, page: u32) {
    report(Step::Page { done, total, page });
}

/// Сообщить о ходе работы, где единицы — не страницы.
pub fn step(done: u32, total: u32) {
    report(Step::Done { done, total });
}

/// Сообщить о ходе работы в единицах, которые операция называет сама.
pub fn named(done: u32, total: u32, unit: &'static str) {
    report(Step::Named { done, total, unit });
}

/// Сообщить, что идёт запись готового файла.
pub fn writing() {
    report(Step::Writing);
}

/// Ход работы в том виде, в каком его видит интерфейс.
///
/// `op` и `unit` задаёт слой команд: операция знает, сколько чего сделала, но
/// не знает, как это называется в ленте инструментов.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpProgress {
    /// Какая операция идёт: «compress», «watermark»…
    pub op: String,
    /// Фаза: «страницы», «обработка», «запись».
    pub phase: String,
    /// Сколько единиц работы готово.
    pub done: u32,
    /// Сколько единиц работы всего.
    pub total: u32,
    /// Чем меряется ход: «страниц», «изображений».
    pub unit: String,
    /// Какая страница только что готова; пусто — считают не страницы.
    pub page: Option<u32>,
    /// Номер задания, которому принадлежит ход: панель отличает свой ход от
    /// чужого, как у распознавания. Пусто — операция шла без регистрации.
    pub job_id: Option<String>,
}

impl OpProgress {
    /// Собрать сообщение о ходе работы под конкретную операцию.
    pub fn new(op: &str, unit: &str, step: Step) -> OpProgress {
        let (phase, done, total, page, unit) = match step {
            Step::Done { done, total } => ("обработка", done, total, None, unit.to_string()),
            Step::Page { done, total, page } => {
                ("страницы", done, total, Some(page), unit.to_string())
            }
            Step::Named { done, total, unit } => ("обработка", done, total, None, unit.to_string()),
            Step::Writing => ("запись", 0, 0, None, unit.to_string()),
        };
        OpProgress {
            op: op.to_string(),
            phase: phase.to_string(),
            done,
            total,
            unit,
            page,
            job_id: None,
        }
    }

    /// Привязать ход к заданию: по номеру панель узнаёт свой.
    pub fn with_job(mut self, id: &str) -> OpProgress {
        self.job_id = Some(id.to_string());
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// Собрать приёмник, который запоминает всё, что пришло.
    fn collector() -> (Sink, Rc<RefCell<Vec<Step>>>) {
        let seen: Rc<RefCell<Vec<Step>>> = Rc::new(RefCell::new(Vec::new()));
        let sink: Sink = {
            let seen = seen.clone();
            Rc::new(move |step: Step| seen.borrow_mut().push(step))
        };
        (sink, seen)
    }

    #[test]
    fn приёмник_видит_отчёты() {
        let (sink, seen) = collector();
        {
            let _scope = Scope::new(sink);
            page(1, 3, 1);
            page(2, 3, 2);
            writing();
        }
        let seen = seen.borrow();
        assert_eq!(seen.len(), 3);
        assert!(matches!(seen[0], Step::Page { done: 1, total: 3, page: 1 }));
        assert!(matches!(seen[1], Step::Page { done: 2, total: 3, page: 2 }));
        assert!(matches!(seen[2], Step::Writing));
    }

    #[test]
    fn приёмник_снимается_самим() {
        let (sink, seen) = collector();
        {
            let _scope = Scope::new(sink);
        }
        // Операция закончилась — приёмника быть не должно: иначе чужая
        // работа пошла бы в её счётчик.
        page(1, 1, 1);
        assert!(seen.borrow().is_empty());
    }

    #[test]
    fn без_приёмника_отчёты_не_падают() {
        // Операция может идти и без слушателя — например, из пакетной
        // обработки, где ход работы ведёт свой движок.
        page(1, 1, 1);
        step(1, 1);
        named(1, 1, "изображений");
        writing();
    }

    #[test]
    fn вложенные_области_восстанавливают_прежнего() {
        let (outer, outer_seen) = collector();
        let (inner, inner_seen) = collector();
        {
            let _scope = Scope::new(outer);
            page(1, 1, 1);
            {
                let _scope = Scope::new(inner);
                page(2, 2, 2);
            }
            // Внутренняя область кончилась — снова слышен внешний.
            page(3, 3, 3);
        }
        assert_eq!(outer_seen.borrow().len(), 2);
        assert_eq!(inner_seen.borrow().len(), 1);
    }

    #[test]
    fn единицы_свои_и_называют_сами() {
        let message = OpProgress::new("compress", "страниц", Step::Named {
            done: 2,
            total: 5,
            unit: "изображений",
        });
        assert_eq!(message.op, "compress");
        assert_eq!(message.phase, "обработка");
        assert_eq!(message.unit, "изображений");
        assert_eq!(message.done, 2);
        assert_eq!(message.total, 5);
        assert_eq!(message.page, None);
    }
}
