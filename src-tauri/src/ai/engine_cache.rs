//! Кэш поднятых моделей: общий доступ и освобождение по снятию.
//!
//! ## Зачем он
//!
//! Подъём модели перевода занимает секунды, а весит она сотни мегабайт.
//! Значит, движок живёт в кэше и переиспользуется: платить цену подъёма на
//! каждый абзац нельзя. Но кэш должен уметь движок **отпустить**: человек
//! нажал «Убрать» — память должна освободиться, а не остаться в куче до
//! конца сеанса.
//!
//! ## Почему не `Box::leak`
//!
//! `Box::leak` отдаёт ссылку `&'static` и теряет владение: значение можно
//! достать только забыв его. Снять такой движок с памяти нельзя в принципе —
//! ни удалением модели с диска, ни закрытием документа. Именно так и было
//! сделано в `nmt` и `fxengine`: кэш отдавал `&'static Mutex<Engine>`, и
//! полусотни мегабайт весов уезжали в никуда.
//!
//! Здесь владение общее (`Arc`): сняли из кэша — и когда последняя ссылка
//! исчезнет, движок освободится по-настоящему.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Поднятая модель в общем владении.
///
/// Мьютекс внутри не случаен: перевод идёт из нескольких потоков, а модель
/// на них одна.
pub type Shared<T> = Arc<Mutex<T>>;

/// Кэш поднятых моделей: по ключу — одна модель.
pub struct EngineCache<T> {
    map: Mutex<HashMap<String, Shared<T>>>,
}

impl<T> EngineCache<T> {
    /// Пустой кэш.
    pub fn new() -> Self {
        EngineCache {
            map: Mutex::new(HashMap::new()),
        }
    }

    /// Модель по ключу, если она уже поднята.
    pub fn get(&self, key: &str) -> Option<Shared<T>> {
        self.map.lock().ok()?.get(key).cloned()
    }

    /// Кладёт модель в кэш.
    pub fn put(&self, key: String, model: Shared<T>) {
        if let Ok(mut map) = self.map.lock() {
            map.insert(key, model);
        }
    }

    /// Снимает модель с кэша.
    ///
    /// Сама модель освободится не сразу, а когда на неё не останется ссылок:
    /// перевод, который идёт прямо сейчас, должен дожить до конца.
    pub fn remove(&self, key: &str) -> Option<Shared<T>> {
        self.map.lock().ok()?.remove(key)
    }

    /// Сколько владельцев у модели в кэше.
    ///
    /// Ноль — модели в кэше нет; единица — она принадлежит только кэшу, и её
    /// снятие освободит память.
    ///
    /// Ссылку не клонируем: клон жил бы до конца подсчёта и завышал бы
    /// результат на единицу — «модель принадлежит только кэшу» читалось бы
    /// как «двое владельцев».
    pub fn refs(&self, key: &str) -> usize {
        match self.map.lock() {
            Ok(map) => map.get(key).map(Arc::strong_count).unwrap_or(0),
            Err(_) => 0,
        }
    }
}

// Ручной `Default`, а не производный: у `Arc<Mutex<T>>` нет `Default` без
// `T: Default`, а кэш отдаёт пустой в любом случае — модели в нём может не
// быть совсем.
impl<T> Default for EngineCache<T> {
    fn default() -> Self {
        EngineCache::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Модель, которая считает, сколько раз её освободили.
    struct Probe(Arc<AtomicUsize>);

    impl Drop for Probe {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// Снятая с кэша модель освобождается.
    ///
    /// Раньше кэш держал движок через `Box::leak`: снять его с памяти было
    /// нельзя, и «Убрать» освобождал место на диске, но не в памяти.
    #[test]
    fn a_removed_model_releases_its_memory() {
        let freed = Arc::new(AtomicUsize::new(0));
        let cache = EngineCache::<Probe>::new();

        cache.put(
            "en-ru".into(),
            Arc::new(Mutex::new(Probe(freed.clone()))),
        );
        assert_eq!(cache.refs("en-ru"), 1, "модель принадлежит кэшу");

        cache.remove("en-ru");
        assert_eq!(
            freed.load(Ordering::SeqCst),
            1,
            "снятая с кэша модель должна освободить память"
        );
        assert_eq!(cache.refs("en-ru"), 0, "в кэше её больше нет");
    }

    /// Модель, которой пользуются, не вышибается из-под работающего перевода.
    #[test]
    fn a_model_in_use_survives_the_removal() {
        let freed = Arc::new(AtomicUsize::new(0));
        let cache = EngineCache::<Probe>::new();
        cache.put(
            "en-ru".into(),
            Arc::new(Mutex::new(Probe(freed.clone()))),
        );

        let borrowed = cache.get("en-ru").expect("модель в кэше");
        cache.remove("en-ru");
        assert_eq!(
            freed.load(Ordering::SeqCst),
            0,
            "работающий движок нельзя освобождать под ногами"
        );

        drop(borrowed);
        assert_eq!(
            freed.load(Ordering::SeqCst),
            1,
            "как только отпустили — освободился"
        );
    }

    /// Повторная запись того же ключа не оставляет старую модель висеть.
    #[test]
    fn a_replaced_model_does_not_stay_in_memory() {
        let freed = Arc::new(AtomicUsize::new(0));
        let cache = EngineCache::<Probe>::new();

        cache.put(
            "en-ru".into(),
            Arc::new(Mutex::new(Probe(freed.clone()))),
        );
        cache.put(
            "en-ru".into(),
            Arc::new(Mutex::new(Probe(freed.clone()))),
        );

        assert_eq!(
            freed.load(Ordering::SeqCst),
            1,
            "старая модель должна освободиться, а не ждать конца сеанса"
        );
        assert_eq!(cache.refs("en-ru"), 1, "новая модель принадлежит кэшу");
    }
}
