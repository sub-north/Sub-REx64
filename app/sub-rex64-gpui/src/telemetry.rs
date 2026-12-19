//! Lightweight native PC telemetry sampler (zero subprocesses, zero console flashes).
//!
//! Uses direct Windows APIs (`GetSystemTimes`, `GlobalMemoryStatusEx`,
//! `GetDiskFreeSpaceExW`) plus dynamic `nvml.dll` loading (`LoadLibraryA` /
//! `GetProcAddress`) for NVIDIA GPU utilization, VRAM, and temperature.
//! Designed to run every `400ms` on a background thread with `< 0.05%` overhead.

use crate::state::PcTelemetry;

#[cfg(windows)]
mod win {
    use super::*;
    use std::ffi::{CStr, c_char, c_void};

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    impl FileTime {
        fn u64(self) -> u64 {
            ((self.high as u64) << 32) | (self.low as u64)
        }
    }

    #[repr(C)]
    struct MemoryStatusEx {
        dw_length: u32,
        dw_memory_load: u32,
        ull_total_phys: u64,
        ull_avail_phys: u64,
        ull_total_page_file: u64,
        ull_avail_page_file: u64,
        ull_total_virtual: u64,
        ull_avail_virtual: u64,
        ull_avail_extended_virtual: u64,
    }

    #[repr(C)]
    #[derive(Default)]
    struct NvmlUtilization {
        gpu: u32,
        memory: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct NvmlMemory {
        total: u64,
        free: u64,
        used: u64,
    }

    type FnNvmlInit = unsafe extern "C" fn() -> i32;
    type FnNvmlGetHandle = unsafe extern "C" fn(u32, *mut *mut c_void) -> i32;
    type FnNvmlGetName = unsafe extern "C" fn(*mut c_void, *mut c_char, u32) -> i32;
    type FnNvmlGetUtil = unsafe extern "C" fn(*mut c_void, *mut NvmlUtilization) -> i32;
    type FnNvmlGetMem = unsafe extern "C" fn(*mut c_void, *mut NvmlMemory) -> i32;
    type FnNvmlGetTemp = unsafe extern "C" fn(*mut c_void, u32, *mut u32) -> i32;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetSystemTimes(
            idle: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
        fn GlobalMemoryStatusEx(buf: *mut MemoryStatusEx) -> i32;
        fn GetDiskFreeSpaceExW(
            dir: *const u16,
            free_avail: *mut u64,
            total_bytes: *mut u64,
            total_free: *mut u64,
        ) -> i32;
        fn LoadLibraryA(name: *const c_char) -> *mut c_void;
        fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
    }

    struct Nvml {
        device: *mut c_void,
        name: Option<String>,
        get_util: FnNvmlGetUtil,
        get_mem: FnNvmlGetMem,
        get_temp: Option<FnNvmlGetTemp>,
    }

    // Safety: NVML device handle is read-only from the single telemetry sampler thread.
    unsafe impl Send for Nvml {}

    impl Nvml {
        fn try_load() -> Option<Self> {
            unsafe {
                let lib = LoadLibraryA(c"nvml.dll".as_ptr());
                if lib.is_null() {
                    return None;
                }
                let init_sym = GetProcAddress(lib, c"nvmlInit_v2".as_ptr());
                let handle_sym = GetProcAddress(lib, c"nvmlDeviceGetHandleByIndex_v2".as_ptr());
                let util_sym = GetProcAddress(lib, c"nvmlDeviceGetUtilizationRates".as_ptr());
                let mem_sym = GetProcAddress(lib, c"nvmlDeviceGetMemoryInfo".as_ptr());
                if init_sym.is_null()
                    || handle_sym.is_null()
                    || util_sym.is_null()
                    || mem_sym.is_null()
                {
                    return None;
                }
                let init: FnNvmlInit = std::mem::transmute(init_sym);
                if init() != 0 {
                    return None;
                }
                let get_handle: FnNvmlGetHandle = std::mem::transmute(handle_sym);
                let mut device: *mut c_void = std::ptr::null_mut();
                if get_handle(0, &mut device) != 0 || device.is_null() {
                    return None;
                }
                let name_sym = GetProcAddress(lib, c"nvmlDeviceGetName".as_ptr());
                let name = if !name_sym.is_null() {
                    let get_name: FnNvmlGetName = std::mem::transmute(name_sym);
                    let mut buf = [0u8; 96];
                    if get_name(device, buf.as_mut_ptr() as *mut c_char, buf.len() as u32) == 0 {
                        CStr::from_ptr(buf.as_ptr() as *const c_char)
                            .to_str()
                            .ok()
                            .map(str::to_string)
                    } else {
                        None
                    }
                } else {
                    None
                };
                let temp_sym = GetProcAddress(lib, c"nvmlDeviceGetTemperature".as_ptr());
                let get_temp = if !temp_sym.is_null() {
                    Some(std::mem::transmute::<*mut c_void, FnNvmlGetTemp>(temp_sym))
                } else {
                    None
                };
                Some(Self {
                    device,
                    name,
                    get_util: std::mem::transmute(util_sym),
                    get_mem: std::mem::transmute(mem_sym),
                    get_temp,
                })
            }
        }

        fn sample(&self, out: &mut PcTelemetry) {
            unsafe {
                if self.name.is_some() {
                    out.gpu_name = self.name.clone();
                }
                let mut util = NvmlUtilization::default();
                if (self.get_util)(self.device, &mut util) == 0 {
                    out.gpu_percent = Some(util.gpu.min(100) as f64);
                }
                let mut mem = NvmlMemory::default();
                if (self.get_mem)(self.device, &mut mem) == 0 && mem.total > 0 {
                    let gib = 1024.0 * 1024.0 * 1024.0;
                    out.vram_used_gb = Some(((mem.used as f64 / gib) * 100.0).round() / 100.0);
                    out.vram_total_gb = Some(((mem.total as f64 / gib) * 100.0).round() / 100.0);
                }
                if let Some(get_temp) = self.get_temp {
                    let mut temp: u32 = 0;
                    // NVML_TEMPERATURE_GPU = 0
                    if get_temp(self.device, 0, &mut temp) == 0 {
                        out.gpu_temp_c = Some(temp as f64);
                    }
                }
            }
        }
    }

    pub struct NativeSampler {
        prev_idle: u64,
        prev_total: u64,
        logical_threads: usize,
        nvml: Option<Nvml>,
        disk_tick: u32,
        cached_disk: (Option<f64>, Option<f64>),
    }

    impl NativeSampler {
        pub fn new() -> Self {
            let (idle, total) = read_cpu_times().unwrap_or((0, 0));
            let logical_threads = std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(1);
            Self {
                prev_idle: idle,
                prev_total: total,
                logical_threads,
                nvml: Nvml::try_load(),
                disk_tick: 0,
                cached_disk: read_disk_c(),
            }
        }

        pub fn sample(&mut self) -> PcTelemetry {
            let mut out = PcTelemetry {
                logical_threads: self.logical_threads,
                disk_drive: Some("C:".into()),
                ..PcTelemetry::default()
            };

            if let Some((idle, total)) = read_cpu_times() {
                let d_idle = idle.saturating_sub(self.prev_idle);
                let d_total = total.saturating_sub(self.prev_total);
                self.prev_idle = idle;
                self.prev_total = total;
                if d_total > 0 {
                    let busy = d_total.saturating_sub(d_idle) as f64;
                    out.cpu_percent = Some(((busy / d_total as f64) * 100.0).clamp(0.0, 100.0));
                }
            }

            if let Some((used_gb, total_gb)) = read_ram_gb() {
                out.ram_used_gb = Some(used_gb);
                out.ram_total_gb = Some(total_gb);
            }

            // Refresh disk every ~4s (10 * 400ms) — zero overhead
            self.disk_tick = self.disk_tick.wrapping_add(1);
            if self.disk_tick % 10 == 0 {
                self.cached_disk = read_disk_c();
            }
            out.disk_free_gb = self.cached_disk.0;
            out.disk_total_gb = self.cached_disk.1;

            if let Some(nvml) = &self.nvml {
                nvml.sample(&mut out);
            }

            out
        }
    }

    fn read_cpu_times() -> Option<(u64, u64)> {
        unsafe {
            let mut idle = FileTime::default();
            let mut kernel = FileTime::default();
            let mut user = FileTime::default();
            if GetSystemTimes(&mut idle, &mut kernel, &mut user) == 0 {
                return None;
            }
            let total = kernel.u64().saturating_add(user.u64());
            Some((idle.u64(), total))
        }
    }

    fn read_ram_gb() -> Option<(f64, f64)> {
        unsafe {
            let mut ms = MemoryStatusEx {
                dw_length: std::mem::size_of::<MemoryStatusEx>() as u32,
                dw_memory_load: 0,
                ull_total_phys: 0,
                ull_avail_phys: 0,
                ull_total_page_file: 0,
                ull_avail_page_file: 0,
                ull_total_virtual: 0,
                ull_avail_virtual: 0,
                ull_avail_extended_virtual: 0,
            };
            if GlobalMemoryStatusEx(&mut ms) == 0 || ms.ull_total_phys == 0 {
                return None;
            }
            let gib = 1024.0 * 1024.0 * 1024.0;
            let total = (ms.ull_total_phys as f64 / gib * 100.0).round() / 100.0;
            let used =
                (ms.ull_total_phys.saturating_sub(ms.ull_avail_phys) as f64 / gib * 100.0).round()
                    / 100.0;
            Some((used, total))
        }
    }

    fn read_disk_c() -> (Option<f64>, Option<f64>) {
        unsafe {
            let wide: Vec<u16> = "C:\\\0".encode_utf16().collect();
            let mut avail = 0u64;
            let mut total = 0u64;
            let mut free = 0u64;
            if GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, &mut total, &mut free) == 0
                || total == 0
            {
                return (None, None);
            }
            let gib = 1024.0 * 1024.0 * 1024.0;
            (
                Some((free as f64 / gib * 10.0).round() / 10.0),
                Some((total as f64 / gib * 10.0).round() / 10.0),
            )
        }
    }
}

#[cfg(windows)]
pub use win::NativeSampler;

#[cfg(not(windows))]
pub struct NativeSampler;

#[cfg(not(windows))]
impl NativeSampler {
    pub fn new() -> Self {
        Self
    }

    pub fn sample(&mut self) -> PcTelemetry {
        PcTelemetry {
            logical_threads: std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(1),
            ..PcTelemetry::default()
        }
    }
}
