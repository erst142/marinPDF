//! Профиль машины: чем она располагает для работы локальных моделей.
//!
//! Нужен ради одного — приговора рядом с каждой моделью в списке: пойдёт,
//! пойдёт на процессоре или не пойдёт вовсе. Человек выбирает модель до
//! загрузки, а не после, и цифра «нужно 8,2 ГБ при 5,1 ГБ свободных» спасает
//! его от получаса скачивания ради неработающего.
//!
//! ## Профиль не кэшируется — и это намеренно
//!
//! Главное число здесь — **свободная** память, а не общая. На машине с 16 ГБ,
//! где двенадцать заняты браузером, модель на шесть гигабайт уйдёт в файл
//! подкачки и будет считать в десятки раз медленнее. Кэшированный профиль
//! судил бы по вчерашней погоде, поэтому каждый запрос считает заново: это
//! пара системных вызовов и перечисление адаптеров, десяток миллисекунд.
//!
//! ## Почему DXGI, а не WMI
//!
//! У `Win32_VideoController.AdapterRAM` тип `uint32`. На любой карте больше
//! четырёх гигабайт он переполняется и показывает 4095 МБ — то есть ровно там,
//! где размер видеопамяти начинает что-то значить, WMI начинает врать.
//! `IDXGIAdapter1::GetDesc1` отдаёт `usize`, а `IDXGIAdapter3` вдобавок
//! сообщает текущий бюджет: сколько драйвер готов отдать **сейчас**, с учётом
//! того, что уже заняли другие программы.
//!
//! ## Встроенная графика делит память с системой
//!
//! У ноутбука без дискретной карты видеопамяти нет вовсе: графика берёт её из
//! оперативной, и бюджет DXGI для неё — это та же оперативная память, только
//! посчитанная второй раз. Поэтому на такой машине квоты DXGI не смотрим, а
//! Windows вместе с графикой гарантируем три гигабайта **общей** памяти.
//!
//! Именно общей, а не свободной. Свободная уже не включает того, что заняли
//! система и графика, и резерв «под Windows», вычтенный из неё, считает их
//! дважды. На ноутбуке разработки (7,4 ГБ, свободно 2,1) такой счёт дал
//! отрицательный бюджет и красную метку «начнётся подкачка» даже модели на
//! 149 МБ — то есть менеджер объявлял непригодным всё на тех самых слабых
//! машинах, ради которых правило и писалось. Поэтому бюджет модели — меньшее
//! из двух: свободное минус обычный запас и общее минус три гигабайта.
//! Второе срабатывает сразу после загрузки системы, когда «свободно» почти
//! всё, а графике и Windows вот-вот понадобится своё.
//!
//! ## Питание
//!
//! Батарею `sysinfo` не показывает — у него есть только датчики температуры, и
//! метка «Battery» там про градусы. Состояние питания берётся системным
//! `GetSystemPowerStatus`: локальная модель на батарее садит ноутбук за
//! считанные десятки минут, и об этом надо предупредить до запуска.
//!
//! COM здесь намеренно не трогается. `CreateDXGIFactory1` работает и без
//! `CoInitializeEx`, а собственный сеанс COM в этом месте означал бы риск
//! наступить на те же грабли, что были в `scan::wia`: временное значение в
//! хвостовом выражении освобождается после локальных переменных, то есть уже
//! после снятия COM.

use serde::Serialize;

// ---------------------------------------------------------------------------
// Профиль
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MachineProfile {
    pub cpu_brand: String,
    pub physical_cores: u32,
    pub logical_cores: u32,
    /// Есть ли AVX2. Без него и ONNX Runtime, и llama.cpp скатываются на
    /// скалярные ядра — разница на инференсе в разы, а не в процентах.
    pub avx2: bool,
    pub total_ram: u64,
    /// Свободно прямо сейчас. Приговор считается по ней.
    pub available_ram: u64,
    pub gpus: Vec<GpuInfo>,
    /// Свободное место там, где лежат модели.
    pub models_free_space: u64,
    pub power: PowerStatus,
}

/// Откуда машина берёт питание.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PowerStatus {
    /// Работает от батареи прямо сейчас. У настольного компьютера — никогда.
    pub on_battery: bool,
    /// Заряд в процентах, если батарея есть и система его знает.
    pub battery_percent: Option<u8>,
}

impl PowerStatus {
    /// Питание от сети — или неизвестно, что для предупреждения одно и то же.
    pub const MAINS: PowerStatus = PowerStatus {
        on_battery: false,
        battery_percent: None,
    };
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GpuInfo {
    pub name: String,
    /// Своя память адаптера. У встроенной графики это ноль или крохи: она
    /// живёт в системной памяти, и считать её за видеопамять нельзя —
    /// «ускорение» на ней упрётся в ту же шину, что и процессор.
    pub dedicated_vram: u64,
    /// Сколько драйвер отдаёт сейчас. Меньше `dedicated_vram` ровно настолько,
    /// насколько видеопамять уже заняли рабочий стол и чужие окна.
    pub available_vram: u64,
    pub integrated: bool,
    pub vendor: GpuVendor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum GpuVendor {
    Nvidia,
    Amd,
    Intel,
    Other,
}

impl MachineProfile {
    /// Лучший ускоритель: дискретный с наибольшим доступным объёмом.
    ///
    /// Встроенные отсеиваются здесь, а не при перечислении: показать их в
    /// списке надо — человек ищет глазами знакомое название, — а считать на
    /// них нет.
    pub fn best_gpu(&self) -> Option<&GpuInfo> {
        self.gpus
            .iter()
            .filter(|gpu| !gpu.integrated)
            .max_by_key(|gpu| gpu.available_vram)
    }

    /// Графика живёт в оперативной памяти: дискретной карты нет, встроенная есть.
    pub fn shares_memory_with_graphics(&self) -> bool {
        self.best_gpu().is_none() && self.gpus.iter().any(|gpu| gpu.integrated)
    }

    /// Сколько оперативной памяти можно отдать модели.
    ///
    /// Свободное минус запас; на машине со встроенной графикой — не больше
    /// общего минус три гигабайта на Windows и графику. См. заголовок модуля.
    pub fn model_budget(&self) -> u64 {
        let spare = self.available_ram.saturating_sub(SYSTEM_RESERVE);
        if self.shares_memory_with_graphics() {
            spare.min(self.total_ram.saturating_sub(APU_RESERVE))
        } else {
            spare
        }
    }
}

/// Снимает профиль машины.
pub fn profile() -> MachineProfile {
    use sysinfo::{CpuRefreshKind, MemoryRefreshKind, RefreshKind, System};

    // Только память и процессор: перечисление процессов и дисков заняло бы на
    // порядок больше времени, а нам из них не нужно ничего.
    //
    // `sysinfo` 0.40 стал падать (`Result`) там, где раньше просто отдавал
    // значения: опрос системы может не удаться, и тогда профиль всё равно
    // нужен — с пустым процессором и нулём памяти, но с живыми видеокартами и
    // питанием, они берутся другими способами.
    let system = System::new_with_specifics(
        RefreshKind::nothing()
            .with_memory(MemoryRefreshKind::nothing().with_ram())
            .with_cpu(CpuRefreshKind::everything()),
    )
    .ok();

    let (cpu_brand, logical_cores, physical_cores, total_ram, available_ram) = match system {
        Some(system) => {
            let cpus = system.cpus();
            let cpu_brand = cpus
                .first()
                .map(|cpu| cpu.brand().trim().to_string())
                .filter(|brand| !brand.is_empty())
                .unwrap_or_else(|| "Неизвестный процессор".to_string());

            let logical_cores = cpus.len() as u32;
            // Счётчик ядер тоже отдаёт `Result`: без него считаем по логическим
            // — как и раньше, когда он был `Option`.
            let physical_cores = System::physical_core_count()
                .map(|count| count as u32)
                .unwrap_or(logical_cores);

            (
                cpu_brand,
                logical_cores,
                physical_cores,
                system.total_memory(),
                system.available_memory(),
            )
        }
        None => ("Неизвестный процессор".to_string(), 0, 0, 0, 0),
    };

    MachineProfile {
        cpu_brand,
        physical_cores,
        logical_cores,
        avx2: avx2(),
        // Единицы — байты, а не килобайты: до версии 0.30 `sysinfo` отдавал
        // килобайты, и поиск до сих пор выдаёт ту документацию первой.
        total_ram,
        available_ram,
        gpus: gpus(),
        models_free_space: free_space(&super::models_dir()),
        power: power(),
    }
}

#[cfg(windows)]
fn power() -> PowerStatus {
    use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

    let mut status = SYSTEM_POWER_STATUS::default();
    if unsafe { GetSystemPowerStatus(&mut status) }.is_err() {
        return PowerStatus::MAINS;
    }
    // `ACLineStatus`: 0 — от батареи, 1 — от сети, 255 — неизвестно.
    // Неизвестное считаем сетью: предупреждать о батарее, которой, может
    // быть, нет, хуже, чем промолчать.
    // `BatteryFlag` 128 — батареи в системе нет; процент 255 — неизвестен.
    let has_battery = status.BatteryFlag != 128;
    PowerStatus {
        on_battery: has_battery && status.ACLineStatus == 0,
        battery_percent: (has_battery && status.BatteryLifePercent <= 100)
            .then_some(status.BatteryLifePercent),
    }
}

#[cfg(not(windows))]
fn power() -> PowerStatus {
    PowerStatus::MAINS
}

fn avx2() -> bool {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        std::arch::is_x86_feature_detected!("avx2")
    }
    #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
    {
        false
    }
}

// ---------------------------------------------------------------------------
// Видеокарты
// ---------------------------------------------------------------------------

/// Запасное правило: меньше этого объёма своей памяти — встроенная графика.
///
/// Только запасное, и вот почему. Встроенная графика AMD получает от BIOS
/// «собственную» память — кусок оперативной, отрезанный под кадровый буфер, —
/// и отрезают его щедро: на ноутбуке разработки с Ryzen 5 3500U и Radeon
/// Vega 8 DXGI показал 1,06 ГБ «своей» памяти и 4,3 ГБ бюджета. По объёму
/// такая графика неотличима от слабой дискретной карты, и модель на два
/// гигабайта получила бы зелёное «поместится в видеопамять» на машине, где
/// никакой видеопамяти нет. Поэтому главный признак — архитектура памяти,
/// которую сообщает Direct3D 12 (см. [`shares_system_memory`]), а порог
/// остаётся на случай, когда спросить не у кого.
const INTEGRATED_LIMIT: u64 = 512 * 1024 * 1024;

#[cfg(windows)]
fn gpus() -> Vec<GpuInfo> {
    use windows::core::Interface;
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, IDXGIAdapter3, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE,
        DXGI_ERROR_NOT_FOUND, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_QUERY_VIDEO_MEMORY_INFO,
    };

    let mut found = Vec::new();
    unsafe {
        let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() else {
            // Нет DXGI — значит нет и ускорителя, о котором стоило бы
            // говорить. Для приговора это просто «считаем на процессоре».
            return found;
        };

        for index in 0..32u32 {
            let adapter = match factory.EnumAdapters1(index) {
                Ok(adapter) => adapter,
                Err(error) if error.code() == DXGI_ERROR_NOT_FOUND => break,
                Err(_) => break,
            };
            let Ok(desc) = adapter.GetDesc1() else {
                continue;
            };

            // Программный отрисовщик (WARP) в списке ускорителей ни к чему: он
            // и есть процессор, только окольным путём.
            if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                continue;
            }

            let name = String::from_utf16_lossy(&desc.Description)
                .trim_end_matches('\0')
                .trim()
                .to_string();
            let dedicated = desc.DedicatedVideoMemory as u64;

            // Бюджет знает только `IDXGIAdapter3` (Windows 10 и новее). Если
            // приведения не вышло, считаем доступным весь объём: завысить
            // оценку здесь честнее, чем показать ноль и объявить рабочую карту
            // непригодной.
            let available = match adapter.cast::<IDXGIAdapter3>() {
                Ok(adapter3) => {
                    let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
                    if adapter3
                        .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info)
                        .is_ok()
                    {
                        info.Budget.saturating_sub(info.CurrentUsage)
                    } else {
                        dedicated
                    }
                }
                Err(_) => dedicated,
            };

            let integrated = shares_system_memory(&adapter, desc.AdapterLuid)
                .unwrap_or(dedicated < INTEGRATED_LIMIT);

            found.push(GpuInfo {
                name,
                dedicated_vram: dedicated,
                available_vram: available,
                integrated,
                vendor: vendor_of(desc.VendorId),
            });
        }
    }
    found
}

/// Делит ли адаптер память с процессором — вопрос к Direct3D 12.
///
/// `D3D12_FEATURE_DATA_ARCHITECTURE::UMA` — прямой ответ драйвера, а не
/// догадка по объёму: у встроенной графики память общая, у дискретной —
/// своя. Этот же признак смотрят игровые движки, решая, копировать ли
/// текстуры в видеопамять.
///
/// `d3d12.dll` грузится на ходу, как `MAPI32.DLL` в `share.rs`: жёсткая
/// привязка сделала бы библиотеку условием запуска всего приложения ради
/// одной строки в окне моделей. Ответ не меняется, пока работает программа,
/// поэтому запоминается по LUID адаптера — устройство Direct3D создаётся один
/// раз на адаптер за сеанс, а не при каждом открытии окна.
///
/// `None` — спросить не удалось: нет Direct3D 12 или адаптер его не тянет.
#[cfg(windows)]
fn shares_system_memory(
    adapter: &windows::Win32::Graphics::Dxgi::IDXGIAdapter1,
    luid: windows::Win32::Foundation::LUID,
) -> Option<bool> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};

    static KNOWN: OnceLock<Mutex<HashMap<(u32, i32), Option<bool>>>> = OnceLock::new();
    let known = KNOWN.get_or_init(|| Mutex::new(HashMap::new()));
    let key = (luid.LowPart, luid.HighPart);
    if let Some(answer) = known.lock().ok().and_then(|map| map.get(&key).copied()) {
        return answer;
    }
    let answer = ask_direct3d(adapter);
    if let Ok(mut map) = known.lock() {
        map.insert(key, answer);
    }
    answer
}

#[cfg(windows)]
fn ask_direct3d(adapter: &windows::Win32::Graphics::Dxgi::IDXGIAdapter1) -> Option<bool> {
    use windows::core::{Interface, GUID, HRESULT, PCSTR, PCWSTR};
    use windows::Win32::Graphics::Direct3D::{D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_11_0};
    use windows::Win32::Graphics::Direct3D12::{
        ID3D12Device, D3D12_FEATURE_ARCHITECTURE, D3D12_FEATURE_DATA_ARCHITECTURE,
    };
    use windows::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };

    type CreateDevice = unsafe extern "system" fn(
        adapter: *mut core::ffi::c_void,
        level: D3D_FEATURE_LEVEL,
        riid: *const GUID,
        device: *mut *mut core::ffi::c_void,
    ) -> HRESULT;

    unsafe {
        let library: Vec<u16> = "d3d12.dll".encode_utf16().chain(Some(0)).collect();
        // Библиотеку не выгружаем: она системная, весит копейки и остаётся
        // на весь сеанс — как и `MAPI32.DLL`.
        //
        // Ищем только в `System32`. Обычный поиск сначала смотрит каталог
        // приложения и текущий каталог, а `d3d12.dll` в списке KnownDLLs
        // Windows не значится — значит, подложенная рядом с программой копия
        // выполнилась бы в нашем процессе. Здесь библиотека системная, и
        // брать её больше неоткуда.
        let module = LoadLibraryExW(
            PCWSTR(library.as_ptr()),
            None,
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
        .ok()?;
        let symbol = GetProcAddress(module, PCSTR(c"D3D12CreateDevice".as_ptr() as *const u8))?;
        let create: CreateDevice = std::mem::transmute(symbol);

        let mut raw: *mut core::ffi::c_void = std::ptr::null_mut();
        create(
            adapter.as_raw(),
            D3D_FEATURE_LEVEL_11_0,
            &ID3D12Device::IID,
            &mut raw,
        )
        .ok()
        .ok()?;
        if raw.is_null() {
            return None;
        }
        // Устройство принадлежит нам и освобождается при выходе из функции.
        let device = ID3D12Device::from_raw(raw);

        let mut architecture = D3D12_FEATURE_DATA_ARCHITECTURE::default();
        device
            .CheckFeatureSupport(
                D3D12_FEATURE_ARCHITECTURE,
                &mut architecture as *mut _ as *mut core::ffi::c_void,
                std::mem::size_of::<D3D12_FEATURE_DATA_ARCHITECTURE>() as u32,
            )
            .ok()?;
        drop(device);
        Some(architecture.UMA.as_bool())
    }
}

#[cfg(not(windows))]
fn gpus() -> Vec<GpuInfo> {
    Vec::new()
}

fn vendor_of(id: u32) -> GpuVendor {
    match id {
        0x10DE => GpuVendor::Nvidia,
        0x1002 | 0x1022 => GpuVendor::Amd,
        0x8086 => GpuVendor::Intel,
        _ => GpuVendor::Other,
    }
}

// ---------------------------------------------------------------------------
// Место на диске
// ---------------------------------------------------------------------------

/// Свободное место на томе, где лежит `path` или его ближайший предок.
#[cfg(windows)]
pub fn free_space(path: &std::path::Path) -> u64 {
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    // Каталога может ещё не быть — до первой загрузки его никто не создаёт.
    // Спрашиваем про ближайшего существующего предка: том у них один.
    let mut probe = path;
    while !probe.exists() {
        match probe.parent() {
            Some(parent) => probe = parent,
            None => return 0,
        }
    }

    let wide = HSTRING::from(probe.as_os_str());
    let mut free = 0u64;
    unsafe {
        if GetDiskFreeSpaceExW(&wide, Some(&mut free), None, None).is_ok() {
            free
        } else {
            0
        }
    }
}

#[cfg(not(windows))]
pub fn free_space(_path: &std::path::Path) -> u64 {
    0
}

// ---------------------------------------------------------------------------
// Приговор
// ---------------------------------------------------------------------------

/// Во что модель обойдётся по памяти.
///
/// Считается по-разному — у ONNX это размер файлов с накладными, у GGUF ещё и
/// кэш ключей-значений, — но приговор выносится одинаково, поэтому посредник.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelNeeds {
    /// Сколько займёт в оперативной памяти.
    pub ram: u64,
    /// Сколько нужно на ускорителе, чтобы считать на нём.
    ///
    /// Ноль означает «на ускоритель не просится»: так работают наши модели
    /// Opus-MT и распознаватель — они мелкие, и процессор для них не уступка,
    /// а штатный режим.
    pub vram: u64,
}

/// Три цвета из задания плюс честное «нечем посчитать».
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Fitness {
    /// Помещается целиком: либо в память ускорителя, либо просто мелкая.
    Recommended,
    /// Пойдёт, но считать будет процессор.
    CpuOnly,
    /// Оперативной памяти не хватает — начнётся подкачка.
    NotRecommended,
    /// Посчитать нечего: нет файла, неизвестен формат, нет рантайма.
    Unavailable,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FitnessVerdict {
    pub fitness: Fitness,
    pub needs_ram: u64,
    pub needs_vram: u64,
    /// Объяснение для человека: «нужно 8,2 ГБ при 5,1 ГБ свободных».
    pub reason: String,
}

/// Запас, который оставляем системе. Выбирать модель так, чтобы она заняла всю
/// свободную память до байта, — это и есть подкачка, только с задержкой.
const SYSTEM_RESERVE: u64 = 1024 * 1024 * 1024;

/// Сколько **общей** памяти остаётся Windows и встроенной графике.
///
/// Верхняя граница из спецификации «два-три гигабайта»: запас жёсткий, а цена
/// ошибки здесь — не жёлтая метка, а подкачка на машине, которая и без модели
/// едва справляется.
const APU_RESERVE: u64 = 3 * 1024 * 1024 * 1024;

/// Выносит приговор о совместимости.
///
/// Считает **ядро**, а не интерфейс: правило «сколько памяти нужно» в двух
/// местах разъехалось бы на первой же правке. Тем же способом однажды
/// разошлись показания фильтра в сканере — лист был чёрно-белым в ленте и
/// цветным в собранном PDF.
pub fn judge(needs: ModelNeeds, machine: &MachineProfile) -> FitnessVerdict {
    let budget = machine.model_budget();

    if needs.ram > budget {
        // Объяснение называет то ограничение, которое сработало: человеку
        // полезнее «закройте браузер», чем «так посчитано».
        let spare = machine.available_ram.saturating_sub(SYSTEM_RESERVE);
        let reason = if machine.shares_memory_with_graphics() && budget < spare {
            format!(
                "Нужно {}, а из {} общей памяти {} остаются Windows и встроенной \
                 графике — не хватит, начнётся подкачка",
                human(needs.ram),
                human(machine.total_ram),
                human(APU_RESERVE)
            )
        } else {
            format!(
                "Нужно {}, свободно {} — не хватит, начнётся подкачка",
                human(needs.ram),
                human(machine.available_ram)
            )
        };
        return FitnessVerdict {
            fitness: Fitness::NotRecommended,
            needs_ram: needs.ram,
            needs_vram: needs.vram,
            reason,
        };
    }

    // Модель, которая на ускоритель не просится, на процессоре не «терпит» —
    // она так и задумана. Помечать её жёлтым значило бы пугать человека там,
    // где всё в порядке.
    if needs.vram == 0 {
        let caveat = if machine.avx2 {
            ""
        } else {
            ", но у процессора нет AVX2 — считать будет заметно дольше"
        };
        return FitnessVerdict {
            fitness: Fitness::Recommended,
            needs_ram: needs.ram,
            needs_vram: 0,
            reason: format!(
                "Займёт около {} оперативной памяти{caveat}",
                human(needs.ram)
            ),
        };
    }

    match machine.best_gpu() {
        Some(gpu) if gpu.available_vram >= needs.vram => FitnessVerdict {
            fitness: Fitness::Recommended,
            needs_ram: needs.ram,
            needs_vram: needs.vram,
            reason: format!(
                "Поместится в видеопамять {} ({} из {} свободно)",
                gpu.name,
                human(gpu.available_vram),
                human(gpu.dedicated_vram)
            ),
        },
        _ => FitnessVerdict {
            fitness: Fitness::CpuOnly,
            needs_ram: needs.ram,
            needs_vram: needs.vram,
            reason: if machine.shares_memory_with_graphics() {
                // Квоты DXGI у встроенной графики — та же оперативная
                // память, посчитанная второй раз. Обещать ускорение на ней
                // значило бы обманывать: упрётся в ту же шину.
                "Дискретной видеокарты нет — считать будет процессор, это в разы \
                 медленнее"
                    .to_string()
            } else {
                format!(
                    "В видеопамять не поместится (нужно {}) — считать будет \
                     процессор, это в разы медленнее",
                    human(needs.vram)
                )
            },
        },
    }
}

/// Приговор для случая, когда считать нечего.
pub fn unavailable(reason: impl Into<String>) -> FitnessVerdict {
    FitnessVerdict {
        fitness: Fitness::Unavailable,
        needs_ram: 0,
        needs_vram: 0,
        reason: reason.into(),
    }
}

/// Объём по-русски: «8,2 ГБ». Запятая, а не точка — текст идёт человеку.
fn human(bytes: u64) -> String {
    const GIB: u64 = 1024 * 1024 * 1024;
    const UNITS: [(&str, u64); 3] = [("ГБ", GIB), ("МБ", 1024 * 1024), ("КБ", 1024)];
    for (name, size) in UNITS {
        if bytes >= size {
            let value = bytes as f64 / size as f64;
            // Десятые доли нужны только у гигабайтов: «118,0 МБ» — это шум.
            return if size == GIB {
                format!("{value:.1} {name}").replace('.', ",")
            } else {
                format!("{value:.0} {name}")
            };
        }
    }
    format!("{bytes} Б")
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1024 * 1024 * 1024;

    fn machine(available_ram: u64, vram: u64) -> MachineProfile {
        MachineProfile {
            cpu_brand: "Тестовый".into(),
            physical_cores: 4,
            logical_cores: 8,
            avx2: true,
            total_ram: 16 * GB,
            available_ram,
            gpus: if vram == 0 {
                Vec::new()
            } else {
                vec![GpuInfo {
                    name: "Тестовая карта".into(),
                    dedicated_vram: vram,
                    available_vram: vram,
                    integrated: false,
                    vendor: GpuVendor::Nvidia,
                }]
            },
            models_free_space: 100 * GB,
            power: PowerStatus::MAINS,
        }
    }

    /// Ноутбук без дискретной карты: графика берёт память из оперативной.
    fn laptop_with_apu(available_ram: u64) -> MachineProfile {
        let mut profile = machine(available_ram, 0);
        profile.gpus = vec![GpuInfo {
            name: "Встроенная графика".into(),
            dedicated_vram: 128 * 1024 * 1024,
            // Бюджет DXGI у встроенной графики выглядит щедрым — это и есть
            // ловушка: он из той же оперативной памяти.
            available_vram: 8 * GB,
            integrated: true,
            vendor: GpuVendor::Intel,
        }];
        profile
    }

    #[test]
    fn a_small_cpu_model_is_recommended() {
        // Переводчик Opus-MT: сотня мегабайт, на ускоритель не просится.
        // Жёлтого «режима процессора» здесь быть не должно — это его штатный
        // режим, а не уступка.
        let verdict = judge(
            ModelNeeds {
                ram: 150 * 1024 * 1024,
                vram: 0,
            },
            &machine(8 * GB, 0),
        );
        assert_eq!(verdict.fitness, Fitness::Recommended);
    }

    #[test]
    fn a_model_that_wants_a_gpu_falls_back_to_the_processor() {
        let verdict = judge(
            ModelNeeds {
                ram: 5 * GB,
                vram: 5 * GB,
            },
            &machine(12 * GB, 4 * GB),
        );
        assert_eq!(verdict.fitness, Fitness::CpuOnly);
    }

    #[test]
    fn a_model_that_fits_the_card_is_recommended() {
        let verdict = judge(
            ModelNeeds {
                ram: 5 * GB,
                vram: 5 * GB,
            },
            &machine(12 * GB, 8 * GB),
        );
        assert_eq!(verdict.fitness, Fitness::Recommended);
    }

    #[test]
    fn swap_risk_outranks_a_spacious_card() {
        // Оперативной памяти не хватает — и никакая видеокарта этого не
        // исправит: веса всё равно сначала читаются в неё.
        let verdict = judge(
            ModelNeeds {
                ram: 12 * GB,
                vram: 2 * GB,
            },
            &machine(6 * GB, 24 * GB),
        );
        assert_eq!(verdict.fitness, Fitness::NotRecommended);
    }

    #[test]
    fn the_system_keeps_its_reserve() {
        // Ровно столько, сколько свободно, — уже перебор: гигабайт оставляем
        // системе, иначе подкачка начнётся не на модели, так на проводнике.
        let verdict = judge(
            ModelNeeds {
                ram: 6 * GB,
                vram: 0,
            },
            &machine(6 * GB, 0),
        );
        assert_eq!(verdict.fitness, Fitness::NotRecommended);
    }

    #[test]
    fn an_integrated_card_is_not_an_accelerator() {
        let mut profile = machine(12 * GB, 2 * GB);
        profile.gpus[0].integrated = true;
        assert!(profile.best_gpu().is_none());
        let verdict = judge(
            ModelNeeds {
                ram: 2 * GB,
                vram: GB,
            },
            &profile,
        );
        assert_eq!(verdict.fitness, Fitness::CpuOnly);
    }

    #[test]
    fn an_apu_keeps_three_gigabytes_of_total_memory() {
        // Восемь всего, семь «свободно» — сразу после загрузки. Модели нужно
        // 5,5. С дискретной картой это влезает (7 − 1 = 6); со встроенной —
        // нет: из восьми общих три остаются Windows и графике.
        let needs = ModelNeeds {
            ram: 11 * GB / 2,
            vram: 11 * GB / 2,
        };
        let mut discrete = machine(7 * GB, 8 * GB);
        discrete.total_ram = 8 * GB;
        assert_ne!(judge(needs, &discrete).fitness, Fitness::NotRecommended);

        let mut apu = laptop_with_apu(7 * GB);
        apu.total_ram = 8 * GB;
        let verdict = judge(needs, &apu);
        assert_eq!(verdict.fitness, Fitness::NotRecommended);
        assert!(verdict.reason.contains("встроенной"), "{}", verdict.reason);
    }

    #[test]
    fn a_small_model_on_a_busy_apu_laptop_is_still_fine() {
        // Настоящие числа ноутбука разработки: 7,4 ГБ всего, 2,1 свободно,
        // Radeon Vega 8. Резерв, вычтенный из свободной, а не из общей, красил
        // здесь в красный даже переводчик на 149 МБ.
        let mut apu = laptop_with_apu(2_492_448_768);
        apu.total_ram = 7_448_621_056;
        let verdict = judge(
            ModelNeeds {
                ram: 149 * 1024 * 1024,
                vram: 0,
            },
            &apu,
        );
        assert_eq!(verdict.fitness, Fitness::Recommended, "{}", verdict.reason);
    }

    #[test]
    fn dxgi_quotas_of_an_apu_are_ignored() {
        // Бюджет DXGI в восемь гигабайт у встроенной графики — не видеопамять.
        // Модель на два гигабайта от этого «ускорителя» зелёной не становится.
        let verdict = judge(
            ModelNeeds {
                ram: 2 * GB,
                vram: 2 * GB,
            },
            &laptop_with_apu(12 * GB),
        );
        assert_eq!(verdict.fitness, Fitness::CpuOnly);
    }

    #[test]
    fn a_machine_without_any_gpu_keeps_the_usual_reserve() {
        // Виртуальная машина без адаптеров — не ноутбук со встроенной
        // графикой: делить память ей не с кем.
        let profile = machine(8 * GB, 0);
        assert!(!profile.shares_memory_with_graphics());
        assert_eq!(profile.model_budget(), 7 * GB);
    }

    #[test]
    fn a_processor_without_avx2_is_named_in_the_explanation() {
        let mut profile = machine(8 * GB, 0);
        profile.avx2 = false;
        let verdict = judge(
            ModelNeeds {
                ram: 150 * 1024 * 1024,
                vram: 0,
            },
            &profile,
        );
        assert_eq!(verdict.fitness, Fitness::Recommended);
        assert!(verdict.reason.contains("AVX2"), "{}", verdict.reason);
    }

    #[test]
    fn volumes_are_written_the_russian_way() {
        assert_eq!(human(8 * GB + 200 * 1024 * 1024), "8,2 ГБ");
        assert_eq!(human(118 * 1024 * 1024), "118 МБ");
    }

    #[test]
    fn the_real_machine_answers() {
        // Профиль обязан собираться без паники и давать осмысленные числа —
        // на машине сборки в том числе.
        let profile = profile();
        assert!(profile.total_ram > 0, "объём памяти не прочитался");
        assert!(profile.logical_cores > 0, "ядра не сосчитались");
    }
}
