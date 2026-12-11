//! Задание Windows (Job Object) для дочерних процессов конвертации.
//!
//! ## Зачем
//!
//! Конвертер офисного документа — это процесс, который сам запускает других:
//! `soffice.exe` поднимает `soffice.bin`, PowerShell — редактор. По таймауту
//! `child.kill()` останавливает только верхний процесс, а тот, что реально
//! завис на диалоге, остаётся висеть и после нашего выхода.
//!
//! Задание Windows решает это на уровне системы: все процессы, попавшие в
//! него, и их потомки умирают разом, когда закрывается последний дескриптор
//! задания. Таймаут, отмена, аварийное завершение приложения — во всех случаях
//! за конвертером остаётся ровно столько процессов, сколько нужно.
//!
//! ## Ограничение
//!
//! Серверы COM (`Word.Application`, `Excel.Application`) запускает не наш
//! процесс, а подсистема DCOM — в дереве процессов конвертера их нет, и в
//! задание они не попадают. Для них по-прежнему действует только таймаут.
//!
//! ## Гонка при присоединении
//!
//! Процесс попадает в задание сразу после запуска, а не в приостановленном
//! виде. Если он успел поднять потомка за эти миллисекунды, потомок в
//! задание не попадёт: в задание попадают только процессы, созданные после
//! присоединения. Загрузка процесса до первого `CreateProcess` занимает
//! дольше, чем создание задания, поэтому на практике это не проявляется.
//!
//! ## Почему свои объявления, а не крейт `windows`
//!
//! Набор функций не менялся с Windows 2000, а объявления через
//! `extern "system"` не зависят от того, как выглядит обёртка в конкретной
//! версии крейта. Четыре функции и три структуры — меньше, чем одна строка
//! зависимости.

/// Дескриптор задания. Пока он жив — процессы в задании живы.
#[cfg(windows)]
pub struct Job {
    handle: *mut core::ffi::c_void,
}

#[cfg(windows)]
mod sys {
    use core::ffi::c_void;

    pub type Handle = *mut c_void;

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct BasicLimit {
        pub per_process_user_time_limit: i64,
        pub per_job_user_time_limit: i64,
        pub limit_flags: u32,
        pub minimum_working_set_size: usize,
        pub maximum_working_set_size: usize,
        pub active_process_limit: u32,
        pub affinity: usize,
        pub priority_class: u32,
        pub scheduling_class: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct IoCounters {
        pub read_operation_count: u64,
        pub write_operation_count: u64,
        pub other_operation_count: u64,
        pub read_transfer_count: u64,
        pub write_transfer_count: u64,
        pub other_transfer_count: u64,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct ExtendedLimit {
        pub basic_limit_information: BasicLimit,
        pub io_info: IoCounters,
        pub process_memory_limit: usize,
        pub job_memory_limit: usize,
        pub peak_process_memory_used: usize,
        pub peak_job_memory_used: usize,
    }

    /// Класс информации `JobObjectExtendedLimitInformation`.
    pub const EXTENDED_LIMIT_INFORMATION: i32 = 9;
    /// `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
    pub const KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;

    #[link(name = "kernel32")]
    extern "system" {
        pub fn CreateJobObjectW(attributes: *mut c_void, name: *const u16) -> Handle;
        pub fn SetInformationJobObject(
            job: Handle,
            class: i32,
            info: *const c_void,
            length: u32,
        ) -> i32;
        pub fn AssignProcessToJobObject(job: Handle, process: Handle) -> i32;
        pub fn CloseHandle(handle: Handle) -> i32;
    }
}

#[cfg(windows)]
impl Job {
    /// Помещает процесс в задание, которое завершает его и потомков при
    /// закрытии дескриптора.
    ///
    /// `None` — задание создать не удалось (или процесс уже в задании, которое
    /// не допускает вложенных). Тогда вызывающий работает по-старому: таймаут
    /// и `kill` верхнего процесса.
    pub fn attach(child: &std::process::Child) -> Option<Job> {
        use std::os::windows::io::AsRawHandle;

        // SAFETY: у всех вызовов простые контракты — нулевые указатели там, где
        // параметр необязателен, и структура, размер которой передан явно.
        unsafe {
            let handle = sys::CreateJobObjectW(core::ptr::null_mut(), core::ptr::null());
            if handle.is_null() {
                return None;
            }
            let mut info: sys::ExtendedLimit = core::mem::zeroed();
            info.basic_limit_information.limit_flags = sys::KILL_ON_JOB_CLOSE;
            let applied = sys::SetInformationJobObject(
                handle,
                sys::EXTENDED_LIMIT_INFORMATION,
                &info as *const sys::ExtendedLimit as *const core::ffi::c_void,
                core::mem::size_of::<sys::ExtendedLimit>() as u32,
            );
            if applied == 0 {
                sys::CloseHandle(handle);
                return None;
            }
            if sys::AssignProcessToJobObject(handle, child.as_raw_handle() as sys::Handle) == 0 {
                sys::CloseHandle(handle);
                return None;
            }
            Some(Job { handle })
        }
    }
}

#[cfg(windows)]
impl Drop for Job {
    fn drop(&mut self) {
        // SAFETY: дескриптор создан нами и больше нигде не используется.
        unsafe {
            sys::CloseHandle(self.handle);
        }
    }
}

/// На других системах заданий нет — конвертер и так один процесс.
#[cfg(not(windows))]
pub struct Job;

#[cfg(not(windows))]
impl Job {
    pub fn attach(_child: &std::process::Child) -> Option<Job> {
        None
    }
}
