//! Двоичный слой TWAIN: структуры, константы и загрузка диспетчера.
//!
//! ## Почему свой слой, а не крейт
//!
//! Единственный крейт `twain` на crates.io остановился на версии 0.1
//! четырёхлетней давности, поддерживает только Windows и тянет за собой
//! `TWAINDSM.dll` **вместе с плагином Qt** — то есть графическую библиотеку
//! ради вызова шести функций. Брать это в настольное приложение нельзя.
//!
//! Сам протокол при этом устроен на удивление скромно: одна точка входа
//! `DSM_Entry`, семь состояний и десяток структур. Описать их вручную дешевле,
//! чем тянуть зависимость, которую некому чинить.
//!
//! ## Выравнивание — главная ловушка
//!
//! В `twain.h` перед объявлениями стоит `#pragma pack(2)`. Это не мелочь: без
//! него `TW_IDENTITY` получает лишние два байта заполнителя перед
//! `SupportedGroups`, и драйвер читает нашу структуру со сдвигом. Проявляется
//! это не отказом, а мусором: имя производителя превращается в кашу, а флаги
//! возможностей — в случайное число. Поэтому у **каждой** структуры здесь
//! стоит `#[repr(C, packed(2))]`.
//!
//! Отсюда же второе правило: к полям упакованной структуры нельзя брать
//! ссылку. `format!("{}", ident.Id)` не скомпилируется, а обход через
//! временную переменную (`let id = ident.Id;`) — скомпилируется и будет верен.
//!
//! ## Разрядность
//!
//! Приложение 64-разрядное, и загрузить в него 32-разрядный источник данных
//! невозможно в принципе — это ограничение Windows, а не наше. Поэтому
//! работают только источники, у которых есть 64-разрядная сборка, а
//! `twain_32.dll` мы даже не пробуем: она загрузится разве что в 32-битном
//! процессе. Полное решение — отдельный 32-разрядный процесс-посредник, и
//! слой ниже устроен так, чтобы его можно было вставить, не трогая остальное.

#![cfg(windows)]

use std::ffi::c_void;
use std::os::raw::c_char;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::HMODULE;
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
    LOAD_LIBRARY_SEARCH_SYSTEM32,
};
use windows::core::{PCSTR, PCWSTR};

use crate::error::{AppError, AppResult};

// ---------------------------------------------------------------------------
// Скалярные типы
// ---------------------------------------------------------------------------

pub type TwStr32 = [c_char; 34];
pub type TwStr64 = [c_char; 66];
pub type TwStr128 = [c_char; 130];

/// Переводит строку протокола в обычную.
///
/// Кодировка здесь — та, что принята в системе, а не UTF-8: `TW_STR32`
/// появился задолго до Unicode. Имена моделей почти всегда латиницей, поэтому
/// разбираем как UTF-8 и, если не вышло, посимвольно как Latin-1 — так строка
/// хотя бы останется читаемой вместо ромбиков.
pub fn from_tw_str(raw: &[c_char]) -> String {
    let bytes: Vec<u8> = raw
        .iter()
        .take_while(|byte| **byte != 0)
        .map(|byte| *byte as u8)
        .collect();
    match std::str::from_utf8(&bytes) {
        Ok(text) => text.trim().to_string(),
        Err(_) => bytes
            .iter()
            .map(|byte| *byte as char)
            .collect::<String>()
            .trim()
            .to_string(),
    }
}

/// Кладёт строку в поле фиксированной длины.
///
/// Обрезка идёт по границе символа, а не байта: разрезанный посередине символ
/// превращает остаток строки в мусор, и разбирать его потом будет не наша
/// сторона, а драйвер. Мы пишем сюда только своё имя латиницей, но правило
/// стоит соблюдать в самой функции, а не в договорённостях о её применении.
pub fn to_tw_str32(text: &str) -> TwStr32 {
    let mut out: TwStr32 = [0; 34];
    let mut end = text.len().min(33);
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    for (slot, byte) in out.iter_mut().zip(text[..end].bytes()) {
        *slot = byte as c_char;
    }
    out
}

/// Число с фиксированной запятой: целая часть плюс доля от 65536.
#[repr(C, packed(2))]
#[derive(Debug, Clone, Copy, Default)]
pub struct TwFix32 {
    pub whole: i16,
    pub frac: u16,
}

impl TwFix32 {
    pub fn from_f32(value: f32) -> TwFix32 {
        // Округление к ближайшему: иначе 300 dpi после двойного пересчёта
        // превращались бы в 299 и устройство молча меняло масштаб.
        let scaled = (value * 65536.0).round() as i64;
        TwFix32 {
            whole: (scaled >> 16) as i16,
            frac: (scaled & 0xffff) as u16,
        }
    }

    pub fn to_f32(self) -> f32 {
        let whole = self.whole as f32;
        let frac = self.frac as f32 / 65536.0;
        // Отрицательные значения хранятся как целое со знаком плюс
        // положительная доля — вычитать её нельзя.
        whole + frac
    }

    /// Тот же набор битов, каким его видит контейнер `TW_ONEVALUE`.
    ///
    /// Порядок слов здесь не выбирают, его диктует раскладка структуры.
    /// `TW_FIX32` — это `{ TW_INT16 Whole; TW_UINT16 Frac; }`, и в поле
    /// `TW_UINT32` контейнера драйвер кладёт её байт в байт. На машине с
    /// младшим байтом впереди целая часть оказывается в **младшем** слове, а
    /// дробная — в старшем.
    ///
    /// Здесь было наоборот, и стоило это настоящего сбоя на живом аппарате:
    /// 75 dpi читались как 75/65536 ≈ 0,001, весь перечень разрешений
    /// схлопывался в «0 dpi», а сканирование шло на том, что драйвер решал
    /// сам. Круговой тест `from_bits(to_bits(x)) == x` этого не ловил — он
    /// сходится при любом соглашении, лишь бы оно было одинаковым с обеих
    /// сторон. Ловит только сверка с настоящей раскладкой памяти, она ниже.
    pub fn to_bits(self) -> u32 {
        ((self.frac as u32) << 16) | (self.whole as u16 as u32)
    }

    pub fn from_bits(bits: u32) -> TwFix32 {
        TwFix32 {
            whole: (bits & 0xffff) as u16 as i16,
            frac: (bits >> 16) as u16,
        }
    }
}

// ---------------------------------------------------------------------------
// Структуры протокола
// ---------------------------------------------------------------------------

#[repr(C, packed(2))]
#[derive(Debug, Clone, Copy)]
pub struct TwVersion {
    pub major: u16,
    pub minor: u16,
    pub language: u16,
    pub country: u16,
    pub info: TwStr32,
}

#[repr(C, packed(2))]
#[derive(Debug, Clone, Copy)]
pub struct TwIdentity {
    pub id: u32,
    pub version: TwVersion,
    pub protocol_major: u16,
    pub protocol_minor: u16,
    pub supported_groups: u32,
    pub manufacturer: TwStr32,
    pub product_family: TwStr32,
    pub product_name: TwStr32,
}

impl Default for TwIdentity {
    fn default() -> Self {
        // Структура протокола: нули — законное начальное состояние, а
        // производный `Default` для массивов такой длины не выводится.
        unsafe { std::mem::zeroed() }
    }
}

impl TwIdentity {
    pub fn name(&self) -> String {
        from_tw_str(&self.product_name)
    }

    pub fn vendor(&self) -> String {
        from_tw_str(&self.manufacturer)
    }

    pub fn family(&self) -> String {
        from_tw_str(&self.product_family)
    }
}

#[repr(C, packed(2))]
#[derive(Debug, Clone, Copy, Default)]
pub struct TwUserInterface {
    /// Показывать окно драйвера. Тип — «широкое» логическое, не байт.
    pub show_ui: u16,
    pub modal_ui: u16,
    pub h_parent: isize,
}

#[repr(C, packed(2))]
#[derive(Debug, Clone, Copy, Default)]
pub struct TwCapability {
    pub cap: u16,
    pub con_type: u16,
    pub h_container: isize,
}

#[repr(C, packed(2))]
#[derive(Debug, Clone, Copy, Default)]
pub struct TwOneValue {
    pub item_type: u16,
    pub item: u32,
}

/// Заголовок перечисления; сами значения лежат следом за структурой.
#[repr(C, packed(2))]
#[derive(Debug, Clone, Copy, Default)]
pub struct TwEnumeration {
    pub item_type: u16,
    pub num_items: u32,
    pub current_index: u32,
    pub default_index: u32,
}

/// Заголовок массива значений.
#[repr(C, packed(2))]
#[derive(Debug, Clone, Copy, Default)]
pub struct TwArray {
    pub item_type: u16,
    pub num_items: u32,
}

#[repr(C, packed(2))]
#[derive(Debug, Clone, Copy, Default)]
pub struct TwRange {
    pub item_type: u16,
    pub min_value: u32,
    pub max_value: u32,
    pub step_size: u32,
    pub default_value: u32,
    pub current_value: u32,
}

#[repr(C, packed(2))]
#[derive(Debug, Clone, Copy, Default)]
pub struct TwPendingXfers {
    pub count: u16,
    pub eoj: u32,
}

#[repr(C, packed(2))]
#[derive(Debug, Clone, Copy, Default)]
pub struct TwStatus {
    pub condition_code: u16,
    pub data: u16,
}

#[repr(C, packed(2))]
#[derive(Debug, Clone, Copy)]
pub struct TwEvent {
    pub p_event: *mut c_void,
    pub tw_message: u16,
}

impl Default for TwEvent {
    fn default() -> Self {
        TwEvent {
            p_event: std::ptr::null_mut(),
            tw_message: 0,
        }
    }
}

#[repr(C, packed(2))]
#[derive(Debug, Clone, Copy, Default)]
pub struct TwImageInfo {
    pub x_resolution: TwFix32,
    pub y_resolution: TwFix32,
    pub image_width: i32,
    pub image_length: i32,
    pub samples_per_pixel: i16,
    pub bits_per_sample: [i16; 8],
    pub bits_per_pixel: i16,
    pub planar: u16,
    pub pixel_type: i16,
    pub compression: u16,
}

// ---------------------------------------------------------------------------
// Константы
// ---------------------------------------------------------------------------

pub const DG_CONTROL: u32 = 0x0001;
pub const DG_IMAGE: u32 = 0x0002;
/// Признак приложения, умеющего TWAIN 2.x.
pub const DF_APP2: u32 = 0x2000_0000;

pub const DAT_CAPABILITY: u16 = 0x0001;
pub const DAT_EVENT: u16 = 0x0002;
pub const DAT_IDENTITY: u16 = 0x0003;
pub const DAT_PARENT: u16 = 0x0004;
pub const DAT_PENDINGXFERS: u16 = 0x0005;
pub const DAT_STATUS: u16 = 0x0008;
pub const DAT_USERINTERFACE: u16 = 0x0009;
pub const DAT_IMAGEINFO: u16 = 0x0101;
pub const DAT_IMAGENATIVEXFER: u16 = 0x0104;

pub const MSG_GET: u16 = 0x0001;
pub const MSG_GETCURRENT: u16 = 0x0002;
pub const MSG_GETDEFAULT: u16 = 0x0003;
pub const MSG_GETFIRST: u16 = 0x0004;
pub const MSG_GETNEXT: u16 = 0x0005;
pub const MSG_SET: u16 = 0x0006;
pub const MSG_RESET: u16 = 0x0007;
pub const MSG_XFERREADY: u16 = 0x0101;
pub const MSG_CLOSEDSREQ: u16 = 0x0102;
pub const MSG_OPENDSM: u16 = 0x0301;
pub const MSG_CLOSEDSM: u16 = 0x0302;
pub const MSG_OPENDS: u16 = 0x0401;
pub const MSG_CLOSEDS: u16 = 0x0402;
pub const MSG_USERSELECT: u16 = 0x0403;
pub const MSG_DISABLEDS: u16 = 0x0501;
pub const MSG_ENABLEDS: u16 = 0x0502;
pub const MSG_ENABLEDSUIONLY: u16 = 0x0503;
pub const MSG_PROCESSEVENT: u16 = 0x0601;
pub const MSG_ENDXFER: u16 = 0x0701;

pub const TWRC_SUCCESS: u16 = 0;
pub const TWRC_FAILURE: u16 = 1;
pub const TWRC_CANCEL: u16 = 3;
pub const TWRC_DSEVENT: u16 = 4;
pub const TWRC_NOTDSEVENT: u16 = 5;
pub const TWRC_XFERDONE: u16 = 6;
pub const TWRC_ENDOFLIST: u16 = 7;

pub const TWON_ARRAY: u16 = 3;
pub const TWON_ENUMERATION: u16 = 4;
pub const TWON_ONEVALUE: u16 = 5;
pub const TWON_RANGE: u16 = 6;

pub const TWTY_INT16: u16 = 0x0001;
pub const TWTY_INT32: u16 = 0x0002;
pub const TWTY_UINT16: u16 = 0x0003;
pub const TWTY_UINT32: u16 = 0x0004;
pub const TWTY_BOOL: u16 = 0x0006;
pub const TWTY_FIX32: u16 = 0x0007;

pub const CAP_XFERCOUNT: u16 = 0x0001;
pub const CAP_FEEDERENABLED: u16 = 0x1002;
pub const CAP_FEEDERLOADED: u16 = 0x1003;
pub const CAP_DUPLEX: u16 = 0x1012;
pub const CAP_DUPLEXENABLED: u16 = 0x1013;
pub const CAP_UICONTROLLABLE: u16 = 0x1014;

pub const ICAP_PIXELTYPE: u16 = 0x0101;
pub const ICAP_UNITS: u16 = 0x0102;
pub const ICAP_XFERMECH: u16 = 0x0103;
pub const ICAP_BITDEPTH: u16 = 0x112b;
pub const ICAP_XRESOLUTION: u16 = 0x1118;
pub const ICAP_YRESOLUTION: u16 = 0x1119;
pub const ICAP_SUPPORTEDSIZES: u16 = 0x1122;

pub const TWPT_BW: u32 = 0;
pub const TWPT_GRAY: u32 = 1;
pub const TWPT_RGB: u32 = 2;

pub const TWUN_INCHES: u32 = 0;
pub const TWSX_NATIVE: u32 = 0;

pub const TWLG_RUSSIAN: u16 = 78;
pub const TWCY_RUSSIA: u16 = 7;

/// Расшифровывает код возврата — иначе в журнале остаётся голая цифра.
pub fn describe_rc(code: u16) -> &'static str {
    match code {
        TWRC_SUCCESS => "успех",
        TWRC_FAILURE => "отказ",
        2 => "проверьте состояние источника",
        TWRC_CANCEL => "отменено пользователем",
        TWRC_DSEVENT => "событие принадлежит источнику",
        TWRC_NOTDSEVENT => "событие не для источника",
        TWRC_XFERDONE => "передача завершена",
        TWRC_ENDOFLIST => "список закончился",
        _ => "неизвестный код",
    }
}

/// Расшифровывает код состояния из `TW_STATUS`.
pub fn describe_condition(code: u16) -> &'static str {
    match code {
        0 => "без замечаний",
        1 => "устройство занято",
        2 => "нарушена последовательность вызовов",
        3 => "нет источника данных",
        4 => "недостаточно памяти",
        5 => "неверная возможность",
        7 => "возможность не поддерживается",
        8 => "возможность нельзя изменить",
        9 => "неверное значение",
        10 => "нет ответа от устройства",
        11 => "бумага закончилась",
        12 => "замятие бумаги",
        13 => "нет крышки или лотка",
        14 => "операция не поддерживается",
        15 => "не хватает данных",
        16 => "неверная последовательность",
        17 => "файл существует",
        18 => "файл не записывается",
        _ => "код состояния устройства",
    }
}

// ---------------------------------------------------------------------------
// Диспетчер источников
// ---------------------------------------------------------------------------

/// Точка входа диспетчера.
///
/// Соглашение о вызове в заголовке названо `PASCAL` — на 32-разрядной Windows
/// это `__stdcall`, на 64-разрядной соглашение одно. `extern "system"` в Rust
/// означает ровно это: то, что принято на текущей платформе.
type DsmEntryProc = unsafe extern "system" fn(
    origin: *mut TwIdentity,
    dest: *mut TwIdentity,
    dg: u32,
    dat: u16,
    msg: u16,
    data: *mut c_void,
) -> u16;

/// Загруженный диспетчер источников данных.
pub struct Dsm {
    entry: DsmEntryProc,
    /// Имя библиотеки, которая в итоге подошла, — для разбора неполадок.
    name: &'static str,
    /// Библиотеку держим до конца работы процесса намеренно: выгружать её,
    /// пока драйвер мог оставить свои потоки, — верный способ упасть на
    /// ровном месте.
    _module: HMODULE,
}

// Диспетчер сам по себе — просто указатель на функцию; правило «все вызовы из
// одного потока» соблюдает сеанс, а не тип.
unsafe impl Send for Dsm {}
unsafe impl Sync for Dsm {}

impl Dsm {
    /// Загружает диспетчер: сначала современный, потом устаревший.
    ///
    /// Только по абсолютным путям: `TWAINDSM.DLL` нет в списке KnownDLLs, и
    /// копия, подложенная в рабочий каталог программы, выполнилась бы вместе
    /// с нами. Имя без пути ищется ещё и в текущем каталоге — а это ровно то
    /// место, куда кладут то, что хотят выполнить.
    ///
    /// ## Почему двух кандидатов мало не бывает
    ///
    /// `TWAINDSM.DLL` — диспетчер версии 2.x, его кладут в системный каталог
    /// установщики современных драйверов. Но огромная доля машин живёт вообще
    /// без него: там есть только `TWAIN_32.DLL` из самой Windows — диспетчер
    /// версии 1.x, который лежит в каталоге Windows с девяностых годов. Через
    /// него, в частности, работает `wiatwain.ds` — переходник, показывающий
    /// любое устройство WIA как источник TWAIN.
    ///
    /// Устаревший диспетчер существует **только в 32-разрядном виде**, и это
    /// одна из двух причин, ради которых написан процесс-посредник (вторая —
    /// изоляция от падения драйвера).
    ///
    /// Точку входа у него спрашиваем двумя способами. По спецификации TWAIN
    /// `DSM_Entry` в `TWAIN_32.DLL` экспортируется **по порядковому номеру 1**,
    /// и у части сборок имени нет вовсе.
    pub fn load() -> AppResult<Dsm> {
        // Порядок важен: современный диспетчер умеет больше, и если он есть,
        // работать надо через него.
        let mut tried: Vec<String> = Vec::new();

        for (name, path) in dsm_candidates() {
            let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
            let module = match unsafe {
                LoadLibraryExW(
                    PCWSTR(wide.as_ptr()),
                    None,
                    // Зависимости ищем рядом с самой библиотекой и в системном
                    // каталоге: рабочий каталог программы в поиск не входит.
                    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
                )
            } {
                Ok(module) => module,
                Err(error) => {
                    tried.push(format!("{}: {error}", path.display()));
                    continue;
                }
            };

            let symbol = unsafe {
                GetProcAddress(module, PCSTR(c"DSM_Entry".as_ptr() as *const u8))
            }
            .or_else(|| {
                // Порядковый номер вместо имени: `MAKEINTRESOURCE(1)` — это
                // просто указатель, у которого значимо только младшее слово.
                unsafe { GetProcAddress(module, PCSTR(1 as *const u8)) }
            });

            match symbol {
                Some(symbol) => {
                    return Ok(Dsm {
                        entry: unsafe { std::mem::transmute::<_, DsmEntryProc>(symbol) },
                        name,
                        _module: module,
                    })
                }
                None => tried.push(format!("{name}: нет точки входа DSM_Entry")),
            }
        }

        Err(AppError::msg(format!(
            "Диспетчер источников TWAIN не найден. Проверено: {}. Он ставится вместе с \
             драйвером сканера; для устройств без TWAIN пользуйтесь ветвью WIA.",
            tried.join("; ")
        )))
    }

    /// Имя библиотеки, через которую идёт работа.
    pub fn name(&self) -> &'static str {
        self.name
    }

    /// Сырой вызов протокола.
    ///
    /// # Безопасность
    ///
    /// `data` обязан указывать на структуру, которую ждёт именно эта тройка
    /// «группа — тип данных — сообщение». Ошибка здесь — чтение чужой памяти
    /// внутри драйвера, а не паника в Rust.
    pub unsafe fn call(
        &self,
        origin: &mut TwIdentity,
        dest: Option<&mut TwIdentity>,
        dg: u32,
        dat: u16,
        msg: u16,
        data: *mut c_void,
    ) -> u16 {
        let dest = match dest {
            Some(identity) => identity as *mut TwIdentity,
            None => std::ptr::null_mut(),
        };
        unsafe { (self.entry)(origin, dest, dg, dat, msg, data) }
    }
}

/// Где искать диспетчер источников TWAIN.
///
/// Только абсолютные пути: имя без пути ищется ещё и в текущем каталоге, а
/// `TWAINDSM.DLL` в списке KnownDLLs не значится — то есть копия рядом с
/// программой выполнилась бы вместе с нами.
///
/// Установщик TWAIN кладёт диспетчер в папку `TWAIN DSM` рядом с программами
/// (`Program Files` в 64-битной Windows, `Program Files (x86)` — в 32-битной),
/// а `TWAIN_32.DLL` из самой Windows лежит в системном каталоге.
fn dsm_candidates() -> Vec<(&'static str, PathBuf)> {
    let mut out: Vec<(&'static str, PathBuf)> = Vec::new();

    // Старый диспетчер существует только в 32-разрядном виде, поэтому в
    // 64-разрядном процессе мы его и не ищем.
    let want_old = cfg!(target_pointer_width = "32");

    // Системный каталог: там лежит `TWAIN_32.DLL` из самой Windows, а изредка —
    // и `TWAINDSM.DLL`, положенный установщиком в System32.
    for var in ["SystemRoot", "WINDIR"] {
        let Ok(root) = std::env::var(var) else {
            continue;
        };
        for sub in ["System32", "SysWOW64"] {
            let dir = Path::new(&root).join(sub);
            if want_old {
                add_candidate(&mut out, "TWAIN_32.DLL", dir.join("TWAIN_32.DLL"));
            }
            add_candidate(&mut out, "TWAINDSM.DLL", dir.join("TWAINDSM.DLL"));
        }
        break;
    }

    // Папка установщика TWAIN.
    for var in [
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramW6432",
        "CommonProgramFiles",
    ] {
        let Ok(dir) = std::env::var(var) else {
            continue;
        };
        add_candidate(
            &mut out,
            "TWAINDSM.DLL",
            Path::new(&dir).join("TWAIN DSM").join("TWAINDSM.DLL"),
        );
    }

    out
}

/// Добавляет путь в список, если такого ещё не было.
fn add_candidate(out: &mut Vec<(&'static str, PathBuf)>, name: &'static str, path: PathBuf) {
    if !out.iter().any(|(_, known)| known == &path) {
        out.push((name, path));
    }
}

/// Наша визитная карточка, которую видит драйвер.
pub fn app_identity() -> TwIdentity {
    TwIdentity {
        id: 0,
        version: TwVersion {
            major: 1,
            minor: 0,
            language: TWLG_RUSSIAN,
            country: TWCY_RUSSIA,
            info: to_tw_str32("marinPDF"),
        },
        protocol_major: 2,
        protocol_minor: 4,
        // Признак `DF_APP2` намеренно **не** выставлен, хотя версия заявлена
        // вторая. Он означает обещание брать память через `DAT_ENTRYPOINT` —
        // собственные функции диспетчера. Без него диспетчер на Windows
        // работает по правилам 1.x, где память приложения и источника — это
        // обычные `GlobalAlloc`/`GlobalFree`. Так меньше движущихся частей, и
        // ровно так же продолжают работать источники, застрявшие в 1.9,
        // которых среди корпоративных аппаратов большинство.
        supported_groups: DG_IMAGE | DG_CONTROL,
        manufacturer: to_tw_str32("marinPDF"),
        product_family: to_tw_str32("marinPDF"),
        product_name: to_tw_str32("marinPDF"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Выравнивание — то самое место, где ручной перенос заголовка ломается
    /// молча. Смещения взяты из `twain.h` при `#pragma pack(2)`.
    #[test]
    fn identity_layout_matches_the_specification() {
        assert_eq!(std::mem::size_of::<TwVersion>(), 42, "TW_VERSION");
        // 4 + 42 + 2 + 2 + 4 + 34 * 3 = 156
        assert_eq!(std::mem::size_of::<TwIdentity>(), 156, "TW_IDENTITY");
        assert_eq!(std::mem::size_of::<TwOneValue>(), 6, "TW_ONEVALUE");
        assert_eq!(std::mem::size_of::<TwEnumeration>(), 14, "TW_ENUMERATION");
        assert_eq!(std::mem::size_of::<TwRange>(), 22, "TW_RANGE");
        assert_eq!(std::mem::size_of::<TwPendingXfers>(), 6, "TW_PENDINGXFERS");
    }

    #[test]
    fn fixed_point_survives_a_round_trip() {
        for dpi in [75.0f32, 100.0, 200.0, 300.0, 600.0, 1200.0] {
            let value = TwFix32::from_f32(dpi);
            assert!(
                (value.to_f32() - dpi).abs() < 0.01,
                "{dpi} превратилось в {}",
                value.to_f32()
            );
            assert_eq!(
                TwFix32::from_bits(value.to_bits()).to_f32(),
                value.to_f32(),
                "разбор битов должен совпадать с исходным числом"
            );
        }
    }

    /// Набор битов обязан совпадать с тем, как структура лежит в памяти.
    ///
    /// Проверка отдельная от круговой не для полноты: круговая сходится при
    /// **любом** соглашении о порядке слов, лишь бы оно было одним и тем же
    /// на записи и на чтении. А драйвер кладёт `TW_FIX32` в поле `TW_UINT32`
    /// контейнера побайтово и о наших соглашениях не знает. Расхождение
    /// проявляется не отказом, а числом меньше единицы вместо разрешения — и
    /// именно так оно однажды и проявилось на живом аппарате.
    #[test]
    fn fix32_bits_match_the_memory_layout() {
        for dpi in [75.0f32, 150.0, 300.0, 600.0, 1200.0] {
            let value = TwFix32::from_f32(dpi);
            let raw: u32 = unsafe { std::mem::transmute::<TwFix32, u32>(value) };
            assert_eq!(
                value.to_bits(),
                raw,
                "{dpi} dpi: биты разошлись с раскладкой памяти"
            );
            assert_eq!(
                TwFix32::from_bits(raw).to_f32(),
                dpi,
                "{dpi} dpi: чтение из памяти драйвера"
            );
        }

        // Отрицательные значения тоже приходят: начало области сканирования
        // бывает со знаком.
        let value = TwFix32::from_f32(-2.5);
        let raw: u32 = unsafe { std::mem::transmute::<TwFix32, u32>(value) };
        assert_eq!(value.to_bits(), raw, "отрицательное число");
        assert_eq!(TwFix32::from_bits(raw).to_f32(), -2.5);
    }

    #[test]
    fn strings_are_trimmed_at_the_first_zero() {
        let packed = to_tw_str32("EPSON Perfection");
        assert_eq!(from_tw_str(&packed), "EPSON Perfection");
        // Длинное имя обрезается по границе символа, а не байта: иначе хвост
        // строки превратился бы в нечитаемый мусор.
        let long = to_tw_str32(&"я".repeat(64));
        let text = from_tw_str(&long);
        assert!(text.len() <= 33, "буфер не должен переполняться: {}", text.len());
        assert!(
            text.chars().all(|symbol| symbol == 'я'),
            "разрезанного посередине символа быть не должно: {text}"
        );
    }
}
