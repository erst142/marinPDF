//! Сборка минимального цветового профиля ICC sRGB.
//!
//! ## Зачем это здесь
//!
//! Стандарт PDF/A требует, чтобы документ нёс `/OutputIntent` — описание
//! целевого цветового пространства, встроенное **потоком ICC**. Без него файл
//! не пройдёт ни одну проверку на соответствие, каким бы правильным ни было
//! всё остальное. Заменить профиль на `/CalRGB` или имя пространства нельзя:
//! спецификация прямо требует ICC-поток.
//!
//! Обычный путь — положить рядом готовый двоичный файл `sRGB.icc` на несколько
//! килобайт. Вместо этого профиль собирается кодом: sRGB — матрично-степенное
//! пространство, и всё, что нужно для корректного профиля, это матрица
//! основных цветов, белая точка и гамма-кривые. Получается около 500 байт,
//! никаких бинарных ресурсов в репозитории и полная прозрачность содержимого.
//!
//! Числа матрицы — стандартные основные цвета sRGB, приведённые к белой точке
//! D50 методом Брэдфорда (так же, как в профиле от ICC).

/// Дробное число ICC: знаковое, 16 бит целой части и 16 бит дробной.
fn s15_fixed16(value: f64) -> [u8; 4] {
    ((value * 65536.0).round() as i32).to_be_bytes()
}

fn tag_xyz(x: f64, y: f64, z: f64) -> Vec<u8> {
    let mut out = Vec::with_capacity(20);
    out.extend_from_slice(b"XYZ ");
    out.extend_from_slice(&[0u8; 4]); // зарезервировано
    out.extend_from_slice(&s15_fixed16(x));
    out.extend_from_slice(&s15_fixed16(y));
    out.extend_from_slice(&s15_fixed16(z));
    out
}

/// Кривая передачи как одно значение гаммы.
///
/// Настоящая передаточная функция sRGB — не чистая степень: у неё линейный
/// участок возле нуля. Но профили с гаммой 2.2 — общепринятое приближение,
/// которое понимают все просмотрщики, и для назначения выходного пространства
/// разница неразличима.
fn tag_curve(gamma: f64) -> Vec<u8> {
    let mut out = Vec::with_capacity(14);
    out.extend_from_slice(b"curv");
    out.extend_from_slice(&[0u8; 4]);
    out.extend_from_slice(&1u32.to_be_bytes()); // одна точка = запись гаммы
    // u8Fixed8: 8 бит целой части, 8 бит дробной.
    let encoded = (gamma * 256.0).round() as u16;
    out.extend_from_slice(&encoded.to_be_bytes());
    out
}

/// Текстовое описание в формате ICC v2 (`textDescriptionType`).
fn tag_description(text: &str) -> Vec<u8> {
    let ascii: Vec<u8> = text.bytes().filter(|b| b.is_ascii()).collect();
    let mut out = Vec::new();
    out.extend_from_slice(b"desc");
    out.extend_from_slice(&[0u8; 4]);
    out.extend_from_slice(&((ascii.len() + 1) as u32).to_be_bytes());
    out.extend_from_slice(&ascii);
    out.push(0);
    out.extend_from_slice(&[0u8; 4]); // код языка Unicode
    out.extend_from_slice(&[0u8; 4]); // длина Unicode-строки
    out.extend_from_slice(&[0u8; 2]); // код системы письма ScriptCode
    out.push(0); // длина строки ScriptCode
    out.extend_from_slice(&[0u8; 67]); // тело ScriptCode фиксированной длины
    out
}

fn tag_text(text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"text");
    out.extend_from_slice(&[0u8; 4]);
    out.extend_from_slice(text.as_bytes());
    out.push(0);
    out
}

fn pad_to_4(data: &mut Vec<u8>) {
    while data.len() % 4 != 0 {
        data.push(0);
    }
}

/// Собирает профиль sRGB, пригодный для `/OutputIntent` в PDF/A.
pub fn srgb_profile() -> Vec<u8> {
    // Порядок тегов в таблице значения не имеет, но принято держать его
    // упорядоченным по сигнатуре.
    let tags: Vec<(&[u8; 4], Vec<u8>)> = vec![
        (b"bTRC", tag_curve(2.2)),
        (b"bXYZ", tag_xyz(0.143_066, 0.060_608, 0.714_096)),
        (b"cprt", tag_text("Public Domain")),
        (b"desc", tag_description("sRGB IEC61966-2.1")),
        (b"gTRC", tag_curve(2.2)),
        (b"gXYZ", tag_xyz(0.385_147, 0.716_873, 0.097_076)),
        (b"rTRC", tag_curve(2.2)),
        (b"rXYZ", tag_xyz(0.436_066, 0.222_488, 0.013_916)),
        // Белая точка профиля всегда D50 — так требует ICC для этого класса.
        (b"wtpt", tag_xyz(0.964_203, 1.0, 0.824_905)),
    ];

    const HEADER_SIZE: usize = 128;
    let table_size = 4 + tags.len() * 12;
    let mut body = Vec::new();
    let mut table = Vec::with_capacity(table_size);
    table.extend_from_slice(&(tags.len() as u32).to_be_bytes());

    for (signature, mut data) in tags {
        let offset = HEADER_SIZE + table_size + body.len();
        let size = data.len();
        table.extend_from_slice(signature);
        table.extend_from_slice(&(offset as u32).to_be_bytes());
        table.extend_from_slice(&(size as u32).to_be_bytes());
        pad_to_4(&mut data);
        body.extend_from_slice(&data);
    }

    let total = HEADER_SIZE + table.len() + body.len();

    let mut header = Vec::with_capacity(HEADER_SIZE);
    header.extend_from_slice(&(total as u32).to_be_bytes()); // размер профиля
    header.extend_from_slice(&[0u8; 4]); // предпочитаемый CMM — не задаём
    header.extend_from_slice(&0x0210_0000u32.to_be_bytes()); // версия ICC 2.1
    header.extend_from_slice(b"mntr"); // класс: устройство отображения
    header.extend_from_slice(b"RGB "); // цветовое пространство данных
    header.extend_from_slice(b"XYZ "); // пространство связи профилей
    // Дата и время создания: 6 полей по 2 байта.
    for value in [2000u16, 1, 1, 0, 0, 0] {
        header.extend_from_slice(&value.to_be_bytes());
    }
    header.extend_from_slice(b"acsp"); // обязательная сигнатура файла
    header.extend_from_slice(&[0u8; 4]); // платформа
    header.extend_from_slice(&[0u8; 4]); // флаги профиля
    header.extend_from_slice(&[0u8; 4]); // производитель устройства
    header.extend_from_slice(&[0u8; 4]); // модель устройства
    header.extend_from_slice(&[0u8; 8]); // атрибуты устройства
    header.extend_from_slice(&0u32.to_be_bytes()); // приоритет: перцепционный
    // Осветитель пространства связи — по стандарту всегда D50.
    header.extend_from_slice(&s15_fixed16(0.964_203));
    header.extend_from_slice(&s15_fixed16(1.0));
    header.extend_from_slice(&s15_fixed16(0.824_905));
    header.extend_from_slice(&[0u8; 4]); // создатель профиля
    header.extend_from_slice(&[0u8; 16]); // контрольная сумма профиля
    header.extend_from_slice(&[0u8; 28]); // резерв
    debug_assert_eq!(header.len(), HEADER_SIZE);

    let mut profile = Vec::with_capacity(total);
    profile.extend_from_slice(&header);
    profile.extend_from_slice(&table);
    profile.extend_from_slice(&body);
    profile
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_is_well_formed() {
        let profile = srgb_profile();
        // Заявленный размер должен совпадать с фактическим.
        let declared = u32::from_be_bytes(profile[0..4].try_into().unwrap()) as usize;
        assert_eq!(declared, profile.len());
        // Обязательная сигнатура на позиции 36.
        assert_eq!(&profile[36..40], b"acsp");
        assert_eq!(&profile[16..20], b"RGB ");
        // Все девять тегов на месте, смещения внутри файла.
        let count = u32::from_be_bytes(profile[128..132].try_into().unwrap()) as usize;
        assert_eq!(count, 9);
        for i in 0..count {
            let base = 132 + i * 12;
            let offset = u32::from_be_bytes(profile[base + 4..base + 8].try_into().unwrap()) as usize;
            let size = u32::from_be_bytes(profile[base + 8..base + 12].try_into().unwrap()) as usize;
            assert!(offset + size <= profile.len(), "тег выходит за границы файла");
        }
    }
}
