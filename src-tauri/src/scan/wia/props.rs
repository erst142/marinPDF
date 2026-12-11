//! Свойства WIA: чтение, запись и разбор допустимых значений.
//!
//! Всё общение с драйвером идёт через `IWiaPropertyStorage` — универсальное
//! хранилище «идентификатор → значение», где значения упакованы в
//! `PROPVARIANT`. Разбирать это объединение руками в каждом месте вызова
//! означало бы размазать `unsafe` по всему модулю, поэтому здесь собраны
//! короткие обёртки: прочитать число, записать число, записать GUID, узнать
//! допустимые значения.
//!
//! ## Про допустимые значения
//!
//! У свойства есть не только значение, но и **атрибуты**: список разрешённых
//! величин (`WIA_PROP_LIST`) либо диапазон с шагом (`WIA_PROP_RANGE`).
//! Спрашивать их обязательно. Записать 1200 dpi в сканер, у которого предел
//! 600, драйвер, скорее всего, откажется — но некоторые молча примут и
//! отсканируют в чём умеют, и тогда собранный PDF получит неверный физический
//! размер листа: пиксели-то мы пересчитываем в пункты по **заявленному**
//! разрешению.
//!
//! Раскладка массива задана самой WIA и в документации выглядит так: у списка
//! нулевой элемент — количество, первый — значение по умолчанию, дальше сами
//! значения; у диапазона — минимум, значение по умолчанию, максимум и шаг.
//! Отсюда константы `WIA_LIST_*` и `WIA_RANGE_*`.

use std::mem::ManuallyDrop;

use windows::Win32::Devices::ImageAcquisition::*;
use windows::Win32::System::Com::StructuredStorage::{
    PropVariantClear, PropVariantToStringAlloc, PROPSPEC, PROPSPEC_0, PROPVARIANT,
};
use windows::Win32::System::Variant::{VARENUM, VT_CLSID, VT_I4, VT_UI4, VT_VECTOR};
use windows::core::GUID;

use crate::error::{AppError, AppResult};

/// Обозначает, что свойство задаётся числовым идентификатором, а не именем.
const PRSPEC_PROPID: u32 = 1;

/// Собирает описатель свойства по его идентификатору.
pub fn spec(property: u32) -> PROPSPEC {
    PROPSPEC {
        ulKind: windows::Win32::System::Com::StructuredStorage::PROPSPEC_KIND(PRSPEC_PROPID),
        Anonymous: PROPSPEC_0 { propid: property },
    }
}

/// Читает строковое свойство.
///
/// Значения приходят упакованными в `PROPVARIANT` — универсальный контейнер
/// COM, где тип содержимого задаётся полем-тегом. Разбирать объединение
/// вручную не будем: `PropVariantToStringAlloc` делает это правильно для
/// любого типа и сам заботится о кодировке.
pub unsafe fn read_string(storage: &IWiaPropertyStorage, property: u32) -> Option<String> {
    let spec = spec(property);
    let mut variant = PROPVARIANT::default();

    unsafe {
        if storage.ReadMultiple(1, &spec, &mut variant).is_err() {
            return None;
        }
        let text = PropVariantToStringAlloc(&variant).ok().and_then(|pwstr| {
            let value = pwstr.to_string().ok();
            // Строку выделила система — освобождать её тоже ей.
            windows::Win32::System::Com::CoTaskMemFree(Some(pwstr.0 as *const _));
            value
        });
        // PROPVARIANT может владеть памятью; без очистки это утечка на
        // каждое прочитанное свойство.
        let _ = PropVariantClear(&mut variant);
        text.filter(|s| !s.trim().is_empty())
    }
}

/// Читает целочисленное свойство.
pub unsafe fn read_i32(storage: &IWiaPropertyStorage, property: u32) -> Option<i32> {
    let spec = spec(property);
    let mut variant = PROPVARIANT::default();

    unsafe {
        if storage.ReadMultiple(1, &spec, &mut variant).is_err() {
            return None;
        }
        let inner = &variant.Anonymous.Anonymous;
        let value = match inner.vt {
            VT_I4 => Some(inner.Anonymous.lVal),
            // Некоторые драйверы отдают беззнаковое — принимаем и его.
            VT_UI4 => Some(inner.Anonymous.ulVal as i32),
            _ => None,
        };
        let _ = PropVariantClear(&mut variant);
        value
    }
}

/// Записывает целочисленное свойство.
///
/// Ошибка здесь — обычное дело: далеко не всякий драйвер поддерживает всякое
/// свойство, и «не умею» приходит как отказ. Поэтому вызывающая сторона
/// собирает такие отказы в примечания, а не прекращает работу.
pub unsafe fn write_i32(storage: &IWiaPropertyStorage, property: u32, value: i32) -> AppResult<()> {
    let spec = spec(property);
    // `ManuallyDrop` здесь обязателен — почему, подробно объяснено в
    // `write_guid`. Коротко: у `PROPVARIANT` есть свой `Drop`, и на
    // самодельном значении он делает не то, что нужно.
    let mut variant = ManuallyDrop::new(PROPVARIANT::default());

    unsafe {
        {
            let inner = &mut variant.Anonymous.Anonymous;
            inner.vt = VT_I4;
            inner.Anonymous.lVal = value;
        }
        storage
            .WriteMultiple(1, &spec, &*variant, WIA_IPA_FIRST)
            .map_err(|e| AppError::msg(format!("свойство {property}: {e}")))
    }
}

/// Читает свойство-идентификатор.
///
/// Нужно, чтобы **проверить** записанный формат, а не поверить в него: часть
/// драйверов молча оставляет свой, и расширение файла разошлось бы с
/// содержимым.
pub unsafe fn read_guid(storage: &IWiaPropertyStorage, property: u32) -> Option<GUID> {
    let spec = spec(property);
    let mut variant = PROPVARIANT::default();

    unsafe {
        if storage.ReadMultiple(1, &spec, &mut variant).is_err() {
            return None;
        }
        let inner = &variant.Anonymous.Anonymous;
        let value = if inner.vt == VT_CLSID && !inner.Anonymous.puuid.is_null() {
            Some(*inner.Anonymous.puuid)
        } else {
            None
        };
        let _ = PropVariantClear(&mut variant);
        value
    }
}

/// Записывает свойство-идентификатор (формат файла задаётся именно так).
///
/// ## Почему `ManuallyDrop`
///
/// У `PROPVARIANT` в крейте `windows` есть собственный `Drop`, и он вызывает
/// `PropVariantClear`. Для значения, **полученного** от системы, это ровно то
/// что нужно. Для значения, собранного нами вручную, — катастрофа: `Clear`
/// смотрит на тег типа и освобождает то, на что указывает поле. У `VT_CLSID`
/// это `CoTaskMemFree(puuid)`, а `puuid` у нас показывает на локальную
/// переменную.
///
/// Освобождение стекового адреса в куче COM — это повреждение кучи. Причём
/// не сразу: программа продолжает работать, пока не тронет испорченный
/// участок, и падает потом, в произвольном месте, с `STATUS_HEAP_CORRUPTION`
/// и без всякой связи со сканером. Именно так это и выглядело: приложение
/// закрывалось молча при попытке сканировать.
///
/// `ManuallyDrop` говорит ровно то, что здесь происходит: вариант ничем не
/// владеет, он одалживает указатель на время одного вызова. Освобождать
/// нечего.
pub unsafe fn write_guid(
    storage: &IWiaPropertyStorage,
    property: u32,
    value: GUID,
) -> AppResult<()> {
    let spec = spec(property);
    let mut variant = ManuallyDrop::new(PROPVARIANT::default());
    // Значение живёт на стеке этой функции; `WriteMultiple` копирует его себе,
    // поэтому времени жизни хватает ровно до конца вызова.
    let mut guid = value;

    unsafe {
        {
            let inner = &mut variant.Anonymous.Anonymous;
            inner.vt = VT_CLSID;
            inner.Anonymous.puuid = &mut guid;
        }
        storage
            .WriteMultiple(1, &spec, &*variant, WIA_IPA_FIRST)
            .map_err(|e| AppError::msg(format!("свойство {property}: {e}")))
    }
}

/// Что устройство разрешает записать в свойство.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Allowed {
    /// Драйвер не назвал ограничений — либо их нет, либо он молчит.
    Any,
    List(Vec<i32>),
    Range { min: i32, max: i32, step: i32 },
}

impl Allowed {
    /// Подбирает ближайшее допустимое значение к желаемому.
    ///
    /// Возвращает `None`, когда подставлять нечего и просимое годится как
    /// есть. Иначе — то, что реально уйдёт в устройство: вызывающая сторона
    /// обязана сказать об этом пользователю, а не подменить молча.
    pub fn nearest(&self, desired: i32) -> Option<i32> {
        match self {
            Allowed::Any => None,
            Allowed::List(values) if values.is_empty() => None,
            Allowed::List(values) => {
                if values.contains(&desired) {
                    return None;
                }
                values
                    .iter()
                    .copied()
                    .min_by_key(|value| (value - desired).abs())
            }
            Allowed::Range { min, max, step } => {
                let clamped = desired.clamp(*min, *max);
                // Шаг нулевой или единичный — округлять не по чему.
                let snapped = if *step > 1 {
                    let offset = ((clamped - min) as f32 / *step as f32).round() as i32;
                    (min + offset * step).min(*max)
                } else {
                    clamped
                };
                (snapped != desired).then_some(snapped)
            }
        }
    }
}

/// Спрашивает у драйвера, что разрешено писать в свойство.
pub unsafe fn allowed(storage: &IWiaPropertyStorage, property: u32) -> Allowed {
    let spec = spec(property);
    let mut flags = 0u32;
    let mut variant = PROPVARIANT::default();

    unsafe {
        if storage
            .GetPropertyAttributes(1, &spec, &mut flags, &mut variant)
            .is_err()
        {
            return Allowed::Any;
        }

        let vector = VARENUM(VT_I4.0 | VT_VECTOR.0);
        let inner = &variant.Anonymous.Anonymous;
        let result = if inner.vt != vector {
            Allowed::Any
        } else {
            let array = &inner.Anonymous.cal;
            let count = array.cElems as usize;
            if array.pElems.is_null() || count == 0 {
                Allowed::Any
            } else {
                let items = std::slice::from_raw_parts(array.pElems, count);
                if flags & WIA_PROP_LIST != 0 {
                    // Нулевой элемент — количество, первый — значение по
                    // умолчанию, всё остальное и есть список.
                    let values: Vec<i32> = items
                        .iter()
                        .skip(WIA_LIST_VALUES as usize)
                        .copied()
                        .collect();
                    if values.is_empty() {
                        Allowed::Any
                    } else {
                        Allowed::List(values)
                    }
                } else if flags & WIA_PROP_RANGE != 0 && count > WIA_RANGE_STEP as usize {
                    Allowed::Range {
                        min: items[WIA_RANGE_MIN as usize],
                        max: items[WIA_RANGE_MAX as usize],
                        step: items[WIA_RANGE_STEP as usize],
                    }
                } else {
                    Allowed::Any
                }
            }
        };

        let _ = PropVariantClear(&mut variant);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_snaps_to_the_closest_offered_value() {
        let allowed = Allowed::List(vec![75, 150, 300, 600]);
        assert_eq!(allowed.nearest(300), None, "точное попадание не подменяем");
        assert_eq!(allowed.nearest(1200), Some(600), "выше предела — берём предел");
        assert_eq!(allowed.nearest(200), Some(150), "200 ближе к 150, чем к 300");
    }

    #[test]
    fn range_respects_both_bounds_and_step() {
        let allowed = Allowed::Range {
            min: 50,
            max: 600,
            step: 50,
        };
        assert_eq!(allowed.nearest(300), None);
        assert_eq!(allowed.nearest(1200), Some(600));
        assert_eq!(allowed.nearest(10), Some(50));
        assert_eq!(allowed.nearest(310), Some(300), "округляем по шагу");
    }

    #[test]
    fn silent_driver_lets_anything_through() {
        assert_eq!(Allowed::Any.nearest(1200), None);
        assert_eq!(Allowed::List(Vec::new()).nearest(1200), None);
    }
}
