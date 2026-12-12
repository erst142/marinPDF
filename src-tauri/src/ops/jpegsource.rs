//! Оценка качества исходного JPEG.
//!
//! ## Зачем
//!
//! Картинка, уже сжатая с качеством 65, от повторного перекодирования с
//! качеством 82 лучше не станет — она станет хуже: второе сжатие выжигает то,
//! что первое ещё донесло. Разница видна глазом, а вес при этом может даже
//! вырасти. Поэтому перед пережатием мы смотрим, сколько «стоило» исходное
//! сжатие, и если оно не хуже просимого, картинку не пережимаем вовсе —
//! отправляем её в lossless-перепаковку, где меняются только таблицы Хаффмана.
//!
//! ## Как считается качество
//!
//! Кодировщик IJG берёт стандартную таблицу квантования и масштабирует её:
//!
//! ```text
//! scale = 5000 / q        при q < 50
//! scale = 200 - 2 * q     при q >= 50
//! value = (base * scale + 50) / 100
//! ```
//!
//! Значения кладутся в сегмент `DQT` в порядке самой таблицы, и таблица
//! яркости (номер 0) — первая. Значит, качество можно восстановить обратно:
//! перебираем сто значений и ищем то, при котором таблица совпадает с
//! исходной. Совпадение проверяется побайтово — так результат не зависит от
//! того, каким кодером сделан файл, а копировкой таблицы отличается.
//!
//! ## Когда оценки нет
//!
//! Таблица может быть и нестандартной: камера, редактор или наш собственный
//! кодировщик вправе писать любую. Тогда совпадений мало, и оценки нет вовсе.
//! Вызывающий код в этом случае ведёт себя как раньше — пережимает картинку
//! обычным порядком. Хуже не станет, а вот пропустить пережатие там, где оно
//! нужно, — значит испортить картинку.
//!
//! Собственные файлы `marinPDF` сюда попадают: `mozjpeg-rs` пишет таблицу
//! ImageMagick, а не стандартную IJG. Повторное сжатие такого файла ничего
//! не портит — кодировщик отдаёт результат не меньше прежнего, и картинка
//! остаётся как была.

/// Стандартная таблица квантования яркости в том порядке, в каком она
/// пишется в сегмент `DQT`.
///
/// Порядок и сами числа — те, что у эталонного кодировщика IJG: при
/// качестве 50 масштаб равен единице, и в файл попадает ровно эта таблица.
const BASE_LUMA: [u32; 64] = [
    16, 11, 12, 14, 12, 10, 16, 14, 13, 14, 18, 17, 16, 19, 24, 40, 26, 24, 22, 22, 24, 49, 35, 37,
    29, 40, 58, 51, 61, 60, 57, 51, 56, 55, 64, 72, 92, 78, 64, 68, 87, 69, 55, 56, 80, 109, 81, 87,
    95, 98, 103, 104, 103, 62, 77, 113, 121, 112, 100, 120, 92, 101, 103, 99,
];

/// Сколько значений таблицы должно совпасть, чтобы оценку можно было
/// считать достоверной.
///
/// Сто — это совпадение всех значений: файл сделан кодировщиком IJG либо
/// совместимым с ним. Меньше половины — значит таблица чужая, и гадать по
/// ней нельзя.
const REQUIRED_MATCHES: u16 = 32;

/// Оценка качества исходного JPEG: от 1 до 100.
///
/// `None` — качество определить не удалось: заголовок не разобран или
/// таблица квантования нестандартная. Вызывающий код обязан в этом случае
/// вести себя как обычно и не пропускать пережатие.
pub fn estimate_quality(bytes: &[u8]) -> Option<u8> {
    let table = luma_table(bytes)?;
    estimate_from_table(&table)
}

/// Таблица квантования яркости из заголовка JPEG.
///
/// `None` — в файле нет разборной таблицы: либо это не JPEG, либо маркеры
/// идут не так, как положено.
fn luma_table(bytes: &[u8]) -> Option<[u8; 64]> {
    // Начало файла: `FF D8`.
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut at = 2usize;
    while at < bytes.len() {
        // Маркер начинается с `FF`; лишние `FF` перед ним — заполнитель.
        if bytes[at] != 0xFF {
            return None;
        }
        while at < bytes.len() && bytes[at] == 0xFF {
            at += 1;
        }
        let marker = *bytes.get(at)?;
        at += 1;
        match marker {
            // Данные пошли: таблицы квантования ниже уже нет.
            0xDA => return None,
            // У этих маркеров длины нет.
            0x01 | 0xD8 | 0xD9 | 0xD0..=0xD7 => continue,
            _ => {}
        }
        let length = u16::from_be_bytes([*bytes.get(at)?, *bytes.get(at + 1)?]) as usize;
        if length < 2 || at + length > bytes.len() {
            return None;
        }
        let payload = &bytes[at + 2..at + length];
        if marker == 0xDB {
            return dqt_table(payload);
        }
        at += length;
    }
    None
}

/// Таблица из сегмента `DQT`.
///
/// Сегмент состоит из пар «точность и номер таблицы», за каждой — 64 или
/// 128 значений. Нужна таблица яркости, то есть с номером 0.
fn dqt_table(payload: &[u8]) -> Option<[u8; 64]> {
    let mut at = 0usize;
    while at < payload.len() {
        let info = payload[at];
        at += 1;
        let precision = info >> 4;
        let id = info & 0x0F;
        let count = if precision == 0 { 64 } else { 128 };
        if at + count > payload.len() {
            return None;
        }
        if id == 0 {
            // Значения крупнее 255 эталонный кодировщик не пишет: такая
            // таблица не его, и оценка качества по ней не годится.
            if precision != 0 {
                return None;
            }
            let mut table = [0u8; 64];
            table.copy_from_slice(&payload[at..at + 64]);
            return Some(table);
        }
        at += count;
    }
    None
}

/// Качество по таблице квантования яркости.
///
/// Перебираются все сто значений качества; для каждого считается, сколько
/// значений таблицы совпало и насколько велико расхождение по остальным.
/// Побеждает то, при котором совпадений больше; при равенстве — то, где
/// расхождение меньше; при равенстве и того — большее качество.
///
/// Последнее правило — осторожное: лучше переоценить качество и оставить
/// картинку как есть (файл чуть больше), чем недооценить и испортить её
/// повторным сжатием.
fn estimate_from_table(table: &[u8; 64]) -> Option<u8> {
    let mut best: Option<(u16, u32, u8)> = None;
    for quality in 1u8..=100 {
        let scaled = scaled_table(quality);
        let mut matches = 0u16;
        let mut difference = 0u32;
        for index in 0..64 {
            let expected = scaled[index];
            let actual = table[index] as u32;
            if expected == actual {
                matches += 1;
            }
            difference += expected.abs_diff(actual);
        }
        let candidate = (matches, u32::MAX - difference, quality);
        if best.is_none_or(|current| candidate > current) {
            best = Some(candidate);
        }
    }
    let (matches, _, quality) = best?;
    if matches < REQUIRED_MATCHES {
        return None;
    }
    Some(quality)
}

/// Таблица квантования, которую эталонный кодировщик пишет при качестве
/// `quality`.
fn scaled_table(quality: u8) -> [u32; 64] {
    let quality = quality as u32;
    let scale = if quality < 50 {
        5000 / quality
    } else {
        200 - quality * 2
    };
    let mut out = [0u32; 64];
    for index in 0..64 {
        let value = (BASE_LUMA[index] * scale + 50) / 100;
        out[index] = value.clamp(1, 255);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// JPEG заданного качества: кодировщик пишет ровно ту таблицу, по
    /// которой оценка и ищется.
    ///
    /// Кодировщик — из крейта `image`: он берёт стандартную таблицу IJG и
    /// масштабирует её по формуле libjpeg, а это ровно то, что мы ищем.
    fn jpeg(quality: u8) -> Vec<u8> {
        let pixels = vec![200u8; 64 * 64 * 3];
        let mut out = Vec::new();
        {
            let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(
                std::io::Cursor::new(&mut out),
                quality,
            );
            encoder
                .encode(&pixels, 64, 64, image::ExtendedColorType::Rgb8)
                .expect("закодировать");
        }
        out
    }

    #[test]
    fn качество_оценивается_по_таблице_квантования() {
        for quality in [60u8, 82, 95] {
            let bytes = jpeg(quality);
            assert_eq!(
                estimate_quality(&bytes),
                Some(quality),
                "качество {quality} должно определяться точно"
            );
        }
    }

    /// Файл, сделанный не эталонным кодировщиком, оценки не даёт.
    ///
    /// `mozjpeg-rs` — наш собственный кодировщик — пишет таблицу ImageMagick,
    /// а не стандартную IJG. Такая таблица «чужая», и гадать по ней нельзя:
    /// вызывающий код обязан вести себя как обычно.
    #[test]
    fn чужая_таблица_оценки_не_даёт() {
        let pixels = vec![200u8; 64 * 64 * 3];
        let bytes = mozjpeg_rs::Encoder::new(mozjpeg_rs::Preset::BaselineBalanced)
            .quality(80)
            .encode_rgb(&pixels, 64, 64)
            .expect("закодировать");
        assert_eq!(
            estimate_quality(&bytes),
            None,
            "наша собственная таблица — не эталонная, оценки быть не должно"
        );
    }

    #[test]
    fn эталонная_таблица_даёт_качество_50() {
        // При качестве 50 масштаб равен единице, и таблица совпадает с той,
        // что лежит в коде. Это проверка самой таблицы, а не разбора файла.
        let bytes = jpeg(50);
        assert_eq!(estimate_quality(&bytes), Some(50));
    }

    #[test]
    fn не_jpeg_качеством_не_считается() {
        assert_eq!(estimate_quality(b"not a jpeg at all"), None);
        assert_eq!(estimate_quality(&[]), None);
    }

    #[test]
    fn чужая_таблица_не_даёт_оценки() {
        // Подменяем таблицу на заведомо нестандартную: совпадений мало, и
        // оценки быть не должно — вызывающий код обязан пережать картинку
        // обычным порядком.
        let mut bytes = jpeg(80);
        let at = bytes
            .windows(2)
            .position(|pair| pair == [0xFF, 0xDB])
            .expect("сегмент DQT");
        let table_at = at + 5;
        for index in 0..64 {
            bytes[table_at + index] = (index as u8).wrapping_mul(3).wrapping_add(1);
        }
        assert_eq!(estimate_quality(&bytes), None);
    }

    #[test]
    fn масштаб_таблицы_совпадает_с_эталонным() {
        // Точечная проверка формулы: при качестве 82 от DCT-коэффициента
        // 16 получается 6, от 40 — 14.
        let scaled = scaled_table(82);
        assert_eq!(scaled[0], 6);
        assert_eq!(scaled[15], 14);
    }
}
/// Стандартные таблицы Хаффмана: сколько кодов каждой длины.
///
/// По ним видно, писал ли файл кодировщик, который таблицы не считал, — а
/// именно такие файлы перепаковка без потерь уменьшает сильнее всего.
const STANDARD_BITS: [([u8; 16], u8, u8); 4] = [
    // Постоянная яркости.
    ([0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0], 0, 0),
    // Переменная яркости.
    ([0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 0x7d], 1, 0),
    // Постоянная цветности.
    ([0, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0], 0, 1),
    // Переменная цветности.
    ([0, 2, 1, 2, 4, 4, 3, 4, 7, 5, 4, 4, 0, 1, 2, 0x77], 1, 1),
];

/// Стандартные ли таблицы Хаффмана в исходном JPEG.
///
/// От этого зависит выигрыш перепаковки без потерь: на стандартных
/// таблицах она уменьшает файл в разы (они рассчитаны на среднюю картинку,
/// а не на страницу с текстом), а на своих — почти не уменьшает.
///
/// `None` — таблиц в файле нет или они не разобрались.
pub fn uses_standard_huffman(bytes: &[u8]) -> Option<bool> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut at = 2usize;
    let mut found = false;
    let mut standard = true;
    while at < bytes.len() {
        if bytes[at] != 0xFF {
            return None;
        }
        while at < bytes.len() && bytes[at] == 0xFF {
            at += 1;
        }
        let marker = *bytes.get(at)?;
        at += 1;
        match marker {
            // Данные пошли: дальше таблиц нет.
            0xDA => break,
            // У этих маркеров длины нет.
            0x01 | 0xD8 | 0xD9 | 0xD0..=0xD7 => continue,
            _ => {}
        }
        let length = u16::from_be_bytes([*bytes.get(at)?, *bytes.get(at + 1)?]) as usize;
        if length < 2 || at + length > bytes.len() {
            return None;
        }
        let payload = &bytes[at + 2..at + length];
        if marker == 0xC4 {
            // Сегмент таблиц: за каждой таблицей — 16 байт счётчиков кодов
            // и сами значения.
            let mut inner = 0usize;
            while inner < payload.len() {
                let info = payload[inner];
                inner += 1;
                if inner + 16 > payload.len() {
                    return None;
                }
                let bits = &payload[inner..inner + 16];
                inner += 16;
                let count: usize = bits.iter().map(|value| *value as usize).sum();
                if inner + count > payload.len() {
                    return None;
                }
                inner += count;
                found = true;
                let (dc, ac) = (info >> 4, info & 0x0F);
                let known = STANDARD_BITS
                    .iter()
                    .find(|(_, table_dc, table_ac)| *table_dc == dc && *table_ac == ac);
                if let Some((expected, _, _)) = known {
                    if expected != bits {
                        standard = false;
                    }
                }
            }
        }
        at += length;
    }
    if found {
        Some(standard)
    } else {
        None
    }
}

