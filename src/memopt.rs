//! Windows OS-level adaptive real-time memory compression and process-tree telemetry.
//! Protects active audio/video playback from CPU throttling while applying Windows EcoQoS
//! (`ProcessPowerThrottling`), `MEMORY_PRIORITY_VERY_LOW`, and working-set trimming to
//! idle/helper WebView2 subprocesses strictly within our own process tree.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Memory::SetProcessWorkingSetSizeEx;
use windows_sys::Win32::System::ProcessStatus::{
    K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, GetProcessTimes, OpenProcess,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA, PROCESS_VM_READ,
};

const PROCESS_SET_INFO: u32 = 0x0200;
const PROCESS_MEMORY_PRIORITY_CLASS: u32 = 0;
const PROCESS_POWER_THROTTLING_CLASS: u32 = 4;
const PROCESS_COMMAND_LINE_INFORMATION: u32 = 60;
const MEMORY_PRIORITY_VERY_LOW: u32 = 1;
const MEMORY_PRIORITY_NORMAL: u32 = 5;
const EXECUTION_SPEED_MASK: u32 = 1;

struct OwnedHandle(HANDLE);

impl OwnedHandle {
    #[inline]
    fn from_raw(h: HANDLE) -> Option<Self> {
        if h.is_null() || h as isize == -1 {
            None
        } else {
            Some(Self(h))
        }
    }

    #[inline]
    fn as_raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 as isize != -1 {
            unsafe { CloseHandle(self.0) };
        }
    }
}

#[repr(C)]
struct UnicodeString {
    length: u16,
    maximum_length: u16,
    buffer: *const u16,
}

#[repr(C)]
struct MemoryPriorityInfo {
    memory_priority: u32,
}

#[repr(C)]
struct PowerThrottlingState {
    version: u32,
    control_mask: u32,
    state_mask: u32,
}

type FnSetProcessInformation = unsafe extern "system" fn(HANDLE, u32, *const c_void, u32) -> i32;
type FnNtQueryInformationProcess =
    unsafe extern "system" fn(HANDLE, u32, *mut c_void, u32, *mut u32) -> i32;
type FnGlobalMemoryStatusEx = unsafe extern "system" fn(*mut MemoryStatusEx) -> i32;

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

#[derive(Clone, Copy, Debug)]
pub struct SystemMemInfo {
    pub load_pct: u32,
    #[allow(dead_code)]
    pub total_phys_mb: f64,
    pub avail_phys_mb: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OomAction {
    AutoReload,
    FallbackManual,
}

#[derive(Debug, Default)]
pub struct OomGuard {
    pub recoveries: u32,
    pub window_start: Option<Instant>,
    pub relief_until: Option<Instant>,
}

impl OomGuard {
    pub fn record_crash(&mut self, now: Instant) -> OomAction {
        let reset = self
            .window_start
            .is_none_or(|start| now.saturating_duration_since(start).as_secs() >= 60);
        if reset {
            self.window_start = Some(now);
            self.recoveries = 1;
        } else {
            self.recoveries += 1;
        }
        if self.recoveries <= 2 {
            self.relief_until = Some(now + std::time::Duration::from_secs(90));
            OomAction::AutoReload
        } else {
            self.relief_until = Some(now + std::time::Duration::from_secs(120));
            OomAction::FallbackManual
        }
    }

    pub fn in_relief(&self, now: Instant) -> bool {
        self.relief_until.is_some_and(|until| now < until)
    }
}

static SET_PROC_INFO: OnceLock<Option<FnSetProcessInformation>> = OnceLock::new();
static NT_QUERY_PROC: OnceLock<Option<FnNtQueryInformationProcess>> = OnceLock::new();
static GLOBAL_MEM_STATUS: OnceLock<Option<FnGlobalMemoryStatusEx>> = OnceLock::new();
static CPU_HIST: OnceLock<Mutex<HashMap<u32, (u64, Instant)>>> = OnceLock::new();
static ROLE_CACHE: OnceLock<Mutex<HashMap<u32, ProcRole>>> = OnceLock::new();
static TRIM_COOLDOWN: OnceLock<Mutex<HashMap<u32, Instant>>> = OnceLock::new();
static POLICY_CACHE: OnceLock<Mutex<HashMap<u32, (bool, bool)>>> = OnceLock::new();

fn set_proc_info_fn() -> Option<FnSetProcessInformation> {
    *SET_PROC_INFO.get_or_init(|| unsafe {
        let name: Vec<u16> = "kernel32.dll\0".encode_utf16().collect();
        let h = GetModuleHandleW(name.as_ptr());
        if h.is_null() {
            return None;
        }
        let p = GetProcAddress(h, b"SetProcessInformation\0".as_ptr())?;
        Some(std::mem::transmute::<_, FnSetProcessInformation>(p))
    })
}

fn nt_query_proc_fn() -> Option<FnNtQueryInformationProcess> {
    *NT_QUERY_PROC.get_or_init(|| unsafe {
        let name: Vec<u16> = "ntdll.dll\0".encode_utf16().collect();
        let h = GetModuleHandleW(name.as_ptr());
        if h.is_null() {
            return None;
        }
        let p = GetProcAddress(h, b"NtQueryInformationProcess\0".as_ptr())?;
        Some(std::mem::transmute::<_, FnNtQueryInformationProcess>(p))
    })
}

fn global_mem_status_fn() -> Option<FnGlobalMemoryStatusEx> {
    *GLOBAL_MEM_STATUS.get_or_init(|| unsafe {
        let name: Vec<u16> = "kernel32.dll\0".encode_utf16().collect();
        let h = GetModuleHandleW(name.as_ptr());
        if h.is_null() {
            return None;
        }
        let p = GetProcAddress(h, b"GlobalMemoryStatusEx\0".as_ptr())?;
        Some(std::mem::transmute::<_, FnGlobalMemoryStatusEx>(p))
    })
}

/// Queries current physical memory load and available RAM from Windows.
pub fn system_memory_info() -> SystemMemInfo {
    let mut ms: MemoryStatusEx = unsafe { std::mem::zeroed() };
    ms.dw_length = std::mem::size_of::<MemoryStatusEx>() as u32;
    if let Some(f) = global_mem_status_fn() {
        if unsafe { f(&mut ms) } != 0 {
            const MB: f64 = 1024.0 * 1024.0;
            return SystemMemInfo {
                load_pct: ms.dw_memory_load,
                total_phys_mb: ms.ull_total_phys as f64 / MB,
                avail_phys_mb: ms.ull_avail_phys as f64 / MB,
            };
        }
    }
    SystemMemInfo {
        load_pct: 50,
        total_phys_mb: 8192.0,
        avail_phys_mb: 4096.0,
    }
}

/// Computes a safe V8 old-space heap limit (MB) scaled to system RAM to prevent
/// Out-of-Memory aborts on heavy SPAs such as YouTube or Spotify.
#[allow(dead_code)]
pub fn recommended_v8_heap_mb(total_phys_mb: f64) -> u32 {
    if total_phys_mb >= 12_000.0 {
        640
    } else if total_phys_mb >= 7_500.0 {
        512
    } else if total_phys_mb >= 3_800.0 {
        384
    } else {
        256
    }
}

/// Computes a safe WebView2 renderer process limit scaled to system RAM.
/// With `--site-per-process` enabled, Chromium still enforces strict cross-site isolation
/// while reusing renderer processes for same-site tabs within this cap.
pub fn recommended_renderer_limit(total_phys_mb: f64) -> u32 {
    if total_phys_mb >= 7_500.0 { 3 } else { 2 }
}

fn cpu_hist() -> &'static Mutex<HashMap<u32, (u64, Instant)>> {
    CPU_HIST.get_or_init(|| Mutex::new(HashMap::new()))
}

fn role_cache() -> &'static Mutex<HashMap<u32, ProcRole>> {
    ROLE_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn trim_cooldown() -> &'static Mutex<HashMap<u32, Instant>> {
    TRIM_COOLDOWN.get_or_init(|| Mutex::new(HashMap::new()))
}

fn policy_cache() -> &'static Mutex<HashMap<u32, (bool, bool)>> {
    POLICY_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Drops exited PIDs from all per-PID caches so Windows PID reuse never assigns
/// a stale role (e.g. Crashpad -> AudioService) or skips a needed policy update.
fn prune_dead_pids(live: &HashSet<u32>, own_pid: u32) {
    if let Ok(mut m) = role_cache().lock() {
        m.retain(|pid, _| live.contains(pid));
    }
    if let Ok(mut m) = cpu_hist().lock() {
        m.retain(|pid, _| live.contains(pid));
    }
    if let Ok(mut m) = policy_cache().lock() {
        m.retain(|pid, _| live.contains(pid));
    }
    if let Ok(mut m) = trim_cooldown().lock() {
        m.retain(|pid, _| *pid == own_pid || live.contains(pid));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcRole {
    Browser,
    Gpu,
    Renderer,
    Extension,
    Audio,
    Utility,
    Crashpad,
}

pub(crate) fn classify_cmdline(cmd: &str) -> ProcRole {
    let low = cmd.to_ascii_lowercase();
    if low.contains("--type=crashpad-handler") {
        ProcRole::Crashpad
    } else if low.contains("--type=gpu-process") {
        ProcRole::Gpu
    } else if low.contains("--type=utility") {
        if low.contains("audioservice") {
            ProcRole::Audio
        } else {
            ProcRole::Utility
        }
    } else if low.contains("--type=renderer") {
        if low.contains("--extension-process") {
            ProcRole::Extension
        } else {
            ProcRole::Renderer
        }
    } else {
        ProcRole::Browser
    }
}

fn decode_unicode_string_buf(buf_u64: &[u64]) -> Option<String> {
    let byte_len_total = buf_u64.len() * std::mem::size_of::<u64>();
    if byte_len_total < std::mem::size_of::<UnicodeString>() {
        return None;
    }
    let us = unsafe { &*(buf_u64.as_ptr() as *const UnicodeString) };
    if us.buffer.is_null() || us.length == 0 || (us.length % 2) != 0 {
        return None;
    }
    let base = buf_u64.as_ptr() as usize;
    let end = base.checked_add(byte_len_total)?;
    let ptr = us.buffer as usize;
    let byte_len = us.length as usize;
    if ptr < base || ptr.checked_add(byte_len)? > end {
        return None;
    }
    let bytes = unsafe { std::slice::from_raw_parts(buf_u64.as_ptr() as *const u8, byte_len_total) };
    let off = ptr - base;
    let utf16: Vec<u16> = bytes[off..off + byte_len]
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    Some(String::from_utf16_lossy(&utf16))
}

unsafe fn query_process_cmdline(h: HANDLE) -> Option<String> {
    let nt_fn = nt_query_proc_fn()?;
    let mut ret_len: u32 = 0;
    let _ = unsafe {
        nt_fn(
            h,
            PROCESS_COMMAND_LINE_INFORMATION,
            std::ptr::null_mut(),
            0,
            &mut ret_len,
        )
    };
    if ret_len == 0 || ret_len > 65536 {
        return None;
    }
    // 8-byte aligned backing store for `UNICODE_STRING` on 64-bit Windows.
    let words = (ret_len as usize).div_ceil(std::mem::size_of::<u64>());
    let mut buf = vec![0u64; words];
    let buf_bytes = (words * std::mem::size_of::<u64>()) as u32;
    let status = unsafe {
        nt_fn(
            h,
            PROCESS_COMMAND_LINE_INFORMATION,
            buf.as_mut_ptr() as *mut c_void,
            buf_bytes,
            &mut ret_len,
        )
    };
    if status < 0 {
        return None;
    }
    decode_unicode_string_buf(&buf)
}

unsafe fn proc_role(pid: u32, h: HANDLE) -> ProcRole {
    if let Ok(map) = role_cache().lock() {
        if let Some(&r) = map.get(&pid) {
            return r;
        }
    }
    let role = unsafe { query_process_cmdline(h) }
        .map(|c| classify_cmdline(&c))
        .unwrap_or(ProcRole::Browser);
    if let Ok(mut map) = role_cache().lock() {
        if map.len() > 256 {
            map.clear();
        }
        map.insert(pid, role);
    }
    role
}

fn cooldown_ready(pid: u32, min_secs: u64) -> bool {
    let Ok(map) = trim_cooldown().lock() else {
        return true;
    };
    match map.get(&pid) {
        Some(prev) => prev.elapsed().as_secs() >= min_secs,
        None => true,
    }
}

fn mark_trimmed(pid: u32) {
    if let Ok(mut map) = trim_cooldown().lock() {
        if map.len() > 256 {
            map.retain(|_, t| t.elapsed().as_secs() < 60);
        }
        map.insert(pid, Instant::now());
    }
}

fn ft_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

unsafe fn sample_cpu_pct(pid: u32, h: HANDLE) -> f64 {
    let mut create: FILETIME = unsafe { std::mem::zeroed() };
    let mut exit: FILETIME = unsafe { std::mem::zeroed() };
    let mut kernel: FILETIME = unsafe { std::mem::zeroed() };
    let mut user: FILETIME = unsafe { std::mem::zeroed() };
    if unsafe { GetProcessTimes(h, &mut create, &mut exit, &mut kernel, &mut user) } == 0 {
        return 0.0;
    }
    let total_100ns = ft_to_u64(kernel).saturating_add(ft_to_u64(user));
    let now = Instant::now();
    if let Ok(mut map) = cpu_hist().lock() {
        let pct = if let Some(&(prev_t, prev_at)) = map.get(&pid) {
            let dt_100ns = now.duration_since(prev_at).as_secs_f64() * 10_000_000.0;
            if dt_100ns > 1000.0 {
                (total_100ns.saturating_sub(prev_t) as f64 / dt_100ns) * 100.0
            } else {
                0.0
            }
        } else {
            0.0
        };
        map.insert(pid, (total_100ns, now));
        if map.len() > 256 {
            map.retain(|_, (_, t)| t.elapsed().as_secs() < 60);
        }
        pct
    } else {
        0.0
    }
}

unsafe fn apply_eco_and_low_mem_handle(h: HANDLE, enable_eco: bool, low_mem: bool) -> bool {
    let Some(set_fn) = set_proc_info_fn() else {
        return false;
    };
    let pri = MemoryPriorityInfo {
        memory_priority: if low_mem {
            MEMORY_PRIORITY_VERY_LOW
        } else {
            MEMORY_PRIORITY_NORMAL
        },
    };
    let ok1 = unsafe {
        set_fn(
            h,
            PROCESS_MEMORY_PRIORITY_CLASS,
            &pri as *const _ as *const c_void,
            std::mem::size_of::<MemoryPriorityInfo>() as u32,
        ) != 0
    };

    let eco = PowerThrottlingState {
        version: 1,
        control_mask: EXECUTION_SPEED_MASK,
        state_mask: if enable_eco { EXECUTION_SPEED_MASK } else { 0 },
    };
    let ok2 = unsafe {
        set_fn(
            h,
            PROCESS_POWER_THROTTLING_CLASS,
            &eco as *const _ as *const c_void,
            std::mem::size_of::<PowerThrottlingState>() as u32,
        ) != 0
    };
    ok1 || ok2
}

/// Sets Windows EcoQoS and/or `MEMORY_PRIORITY` for a process (`pid == 0` means self).
#[allow(dead_code)]
pub fn set_process_eco_and_low_mem(pid: u32, enable_eco: bool, low_mem: bool) -> bool {
    if pid == 0 {
        return unsafe { apply_eco_and_low_mem_handle(GetCurrentProcess(), enable_eco, low_mem) };
    }
    let Some(h) = OwnedHandle::from_raw(unsafe {
        OpenProcess(PROCESS_SET_INFO | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid)
    }) else {
        return false;
    };
    let ok = unsafe { apply_eco_and_low_mem_handle(h.as_raw(), enable_eco, low_mem) };
    if ok {
        if let Ok(mut map) = policy_cache().lock() {
            map.insert(pid, (enable_eco, low_mem));
        }
    }
    ok
}

/// Collects all descendant PIDs of the current process (WebView2 worker tree).
pub fn child_pids() -> Vec<u32> {
    let my_pid = unsafe { GetCurrentProcessId() };
    let mut children_map: HashMap<u32, Vec<u32>> = HashMap::new();
    unsafe {
        let Some(snap) = OwnedHandle::from_raw(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0))
        else {
            return Vec::new();
        };
        let mut pe: PROCESSENTRY32W = std::mem::zeroed();
        pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap.as_raw(), &mut pe) != 0 {
            loop {
                children_map
                    .entry(pe.th32ParentProcessID)
                    .or_default()
                    .push(pe.th32ProcessID);
                if Process32NextW(snap.as_raw(), &mut pe) == 0 {
                    break;
                }
            }
        }
    }

    let mut visited = HashSet::new();
    let mut stack = vec![my_pid];
    let mut result = Vec::new();
    while let Some(pid) = stack.pop() {
        if let Some(kids) = children_map.get(&pid) {
            for &k in kids {
                if visited.insert(k) {
                    result.push(k);
                    stack.push(k);
                }
            }
        }
    }
    result
}

unsafe fn query_proc_mem(h: HANDLE) -> (usize, usize) {
    let mut pmc: PROCESS_MEMORY_COUNTERS_EX = unsafe { std::mem::zeroed() };
    pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    let ok = unsafe {
        K32GetProcessMemoryInfo(
            h,
            &mut pmc as *mut PROCESS_MEMORY_COUNTERS_EX as *mut PROCESS_MEMORY_COUNTERS,
            pmc.cb,
        )
    };
    if ok != 0 {
        (pmc.WorkingSetSize, pmc.PrivateUsage)
    } else {
        (0, 0)
    }
}

/// Samples real-time memory across the whole process tree (browser + WebView2 children).
/// Returns `(total_ws_mb, total_priv_mb, process_count)`.
pub fn tree_memory_mb() -> (f64, f64, usize) {
    let mut total_ws: usize = 0;
    let mut total_priv: usize = 0;
    let mut count = 0usize;
    unsafe {
        let (ws, priv_u) = query_proc_mem(GetCurrentProcess());
        total_ws += ws;
        total_priv += priv_u;
        count += 1;

        for pid in child_pids() {
            let h = OwnedHandle::from_raw(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid))
                .or_else(|| {
                    OwnedHandle::from_raw(OpenProcess(
                        PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ,
                        0,
                        pid,
                    ))
                });
            if let Some(h) = h {
                let (kws, kpriv) = query_proc_mem(h.as_raw());
                if kws > 0 || kpriv > 0 {
                    total_ws += kws;
                    total_priv += kpriv;
                    count += 1;
                }
            }
        }
    }
    const MB: f64 = 1024.0 * 1024.0;
    (total_ws as f64 / MB, total_priv as f64 / MB, count)
}

/// Samples real-time memory across the process tree using WebView2-supplied PIDs/roles
/// when available (zero `CreateToolhelp32Snapshot`), falling back to `tree_memory_mb()`.
#[allow(dead_code)]
pub fn tree_memory_with_roles(known: Option<&[(u32, ProcRole)]>) -> (f64, f64, usize) {
    let Some(roles) = known.filter(|r| !r.is_empty()) else {
        return tree_memory_mb();
    };
    let own_pid = unsafe { GetCurrentProcessId() };
    let mut total_ws: usize = 0;
    let mut total_priv: usize = 0;
    let mut count = 0usize;
    let mut seen = HashSet::with_capacity(roles.len() + 1);
    seen.insert(own_pid);
    unsafe {
        let (ws, priv_u) = query_proc_mem(GetCurrentProcess());
        total_ws += ws;
        total_priv += priv_u;
        count += 1;

        for &(pid, _role) in roles {
            if !seen.insert(pid) {
                continue;
            }
            let h = OwnedHandle::from_raw(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid))
                .or_else(|| {
                    OwnedHandle::from_raw(OpenProcess(
                        PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ,
                        0,
                        pid,
                    ))
                });
            if let Some(h) = h {
                let (kws, kpriv) = query_proc_mem(h.as_raw());
                if kws > 0 || kpriv > 0 {
                    total_ws += kws;
                    total_priv += kpriv;
                    count += 1;
                }
            }
        }
    }
    if count <= 1 {
        return tree_memory_mb();
    }
    const MB: f64 = 1024.0 * 1024.0;
    (total_ws as f64 / MB, total_priv as f64 / MB, count)
}

/// Role-aware adaptive OS memory compression using WebView2-supplied PIDs/roles when
/// available (skips `CreateToolhelp32Snapshot`). Resolves `Utility` -> `Audio` once via
/// cached command-line check so `AudioService` is never EcoQoS-throttled.
pub fn adaptive_compress_with_roles(
    has_keep_awake: bool,
    known: Option<&[(u32, ProcRole)]>,
) -> (usize, usize) {
    let Some(roles) = known.filter(|r| !r.is_empty()) else {
        return adaptive_compress_tree(has_keep_awake);
    };
    const MB: usize = 1024 * 1024;
    let total_ws_budget: usize = if has_keep_awake { 160 * MB } else { 64 * MB };
    let mut trimmed = 0usize;
    let mut eco_applied = 0usize;
    let mut total_ws = 0usize;

    let own_pid = unsafe { GetCurrentProcessId() };
    let live_set: HashSet<u32> = roles
        .iter()
        .map(|&(pid, _)| pid)
        .filter(|&pid| pid != own_pid)
        .collect();
    if live_set.is_empty() {
        return adaptive_compress_tree(has_keep_awake);
    }
    prune_dead_pids(&live_set, own_pid);

    unsafe {
        let (own_ws, _) = query_proc_mem(GetCurrentProcess());
        if own_ws > 8 * MB
            && cooldown_ready(own_pid, 6)
            && SetProcessWorkingSetSizeEx(GetCurrentProcess(), usize::MAX, usize::MAX, 0) != 0
        {
            mark_trimmed(own_pid);
            trimmed += 1;
            total_ws += own_ws / 4;
        } else {
            total_ws += own_ws;
        }

        let mut seen = HashSet::with_capacity(roles.len() + 1);
        seen.insert(own_pid);
        let mut candidates: Vec<(u32, OwnedHandle, usize, f64)> = Vec::new();
        for &(pid, hint_role) in roles {
            if !seen.insert(pid) {
                continue;
            }
            let mut has_set_info = true;
            let h = OwnedHandle::from_raw(OpenProcess(
                PROCESS_SET_QUOTA | PROCESS_SET_INFO | PROCESS_QUERY_LIMITED_INFORMATION,
                0,
                pid,
            ))
            .or_else(|| {
                has_set_info = false;
                OwnedHandle::from_raw(OpenProcess(
                    PROCESS_SET_QUOTA | PROCESS_QUERY_LIMITED_INFORMATION,
                    0,
                    pid,
                ))
            });
            let Some(h) = h else {
                continue;
            };
            // Resolve Utility once so AudioService is never EcoQoS-throttled.
            let role = if hint_role == ProcRole::Utility {
                proc_role(pid, h.as_raw())
            } else {
                hint_role
            };
            let (ws, _) = query_proc_mem(h.as_raw());
            let cpu = sample_cpu_pct(pid, h.as_raw());

            let (want_eco, want_low, thresh_mb, min_gap) = match role {
                ProcRole::Crashpad | ProcRole::Utility => (true, true, MB, 4u64),
                ProcRole::Audio => (false, !has_keep_awake, 16 * MB, 12u64),
                ProcRole::Extension => (cpu <= 4.0, false, 14 * MB, 10u64),
                ProcRole::Browser => (cpu <= 2.0, true, 10 * MB, 5u64),
                ProcRole::Gpu => {
                    if cpu > 25.0 {
                        (false, false, 24 * MB, 5u64)
                    } else {
                        (cpu <= 2.0, true, 10 * MB, 5u64)
                    }
                }
                ProcRole::Renderer => {
                    if cpu > 20.0 || has_keep_awake {
                        let low = !(has_keep_awake && cpu > 15.0);
                        (false, low, 28 * MB, 4u64)
                    } else {
                        (cpu <= 2.0, true, 12 * MB, 4u64)
                    }
                }
            };

            let prev_policy = policy_cache()
                .lock()
                .ok()
                .and_then(|m| m.get(&pid).copied());
            if has_set_info && prev_policy != Some((want_eco, want_low)) {
                if apply_eco_and_low_mem_handle(h.as_raw(), want_eco, want_low) {
                    if let Ok(mut m) = policy_cache().lock() {
                        m.insert(pid, (want_eco, want_low));
                    }
                    if want_eco {
                        eco_applied += 1;
                    }
                }
            } else if want_eco && prev_policy == Some((true, want_low)) {
                eco_applied += 1;
            }

            let did_trim = ws > thresh_mb
                && cooldown_ready(pid, min_gap)
                && SetProcessWorkingSetSizeEx(h.as_raw(), usize::MAX, usize::MAX, 0) != 0;
            if did_trim {
                mark_trimmed(pid);
                trimmed += 1;
                total_ws += ws / 4;
            } else {
                total_ws += ws;
                if role != ProcRole::Audio && ws > 5 * MB && candidates.len() < 32 {
                    candidates.push((pid, h, ws, cpu));
                }
            }
        }

        if total_ws > total_ws_budget {
            candidates.sort_by(|a, b| b.2.cmp(&a.2));
            for (pid, h, ws, cpu) in candidates {
                if total_ws <= total_ws_budget {
                    break;
                }
                let gap = if total_ws > 96 * MB {
                    2
                } else if cpu > 18.0 {
                    5
                } else {
                    3
                };
                if !cooldown_ready(pid, gap) {
                    continue;
                }
                if SetProcessWorkingSetSizeEx(h.as_raw(), usize::MAX, usize::MAX, 0) != 0 {
                    mark_trimmed(pid);
                    trimmed += 1;
                    total_ws = total_ws.saturating_sub((ws * 3) / 4);
                }
            }
        }
    }

    (trimmed, eco_applied)
}

/// Role-aware, budget-driven adaptive OS memory compression.
/// - Reuses a single process handle per child PID (zero redundant `OpenProcess` calls).
/// - Prunes exited PIDs from caches to prevent PID-reuse misclassification.
/// - Protects active Audio and keep-awake playback while applying EcoQoS + WS trimming to helpers.
/// - When total working set exceeds the 64 MB target budget, trims the largest non-audio processes.
/// Returns `(trimmed_procs, eco_applied_procs)`.
pub fn adaptive_compress_tree(has_keep_awake: bool) -> (usize, usize) {
    const MB: usize = 1024 * 1024;
    let total_ws_budget: usize = if has_keep_awake { 160 * MB } else { 64 * MB };
    let mut trimmed = 0usize;
    let mut eco_applied = 0usize;
    let mut total_ws = 0usize;

    let own_pid = unsafe { GetCurrentProcessId() };
    let kids = child_pids();
    let live_set: HashSet<u32> = kids.iter().copied().collect();
    prune_dead_pids(&live_set, own_pid);

    unsafe {
        let (own_ws, _) = query_proc_mem(GetCurrentProcess());
        if own_ws > 8 * MB
            && cooldown_ready(own_pid, 6)
            && SetProcessWorkingSetSizeEx(GetCurrentProcess(), usize::MAX, usize::MAX, 0) != 0
        {
            mark_trimmed(own_pid);
            trimmed += 1;
            total_ws += own_ws / 4;
        } else {
            total_ws += own_ws;
        }

        if kids.is_empty() {
            return (trimmed, eco_applied);
        }

        let mut candidates: Vec<(u32, OwnedHandle, usize, f64)> = Vec::new();
        for pid in kids {
            let mut has_set_info = true;
            let h = OwnedHandle::from_raw(OpenProcess(
                PROCESS_SET_QUOTA | PROCESS_SET_INFO | PROCESS_QUERY_LIMITED_INFORMATION,
                0,
                pid,
            ))
            .or_else(|| {
                has_set_info = false;
                OwnedHandle::from_raw(OpenProcess(
                    PROCESS_SET_QUOTA | PROCESS_QUERY_LIMITED_INFORMATION,
                    0,
                    pid,
                ))
            });
            let Some(h) = h else {
                continue;
            };
            let role = proc_role(pid, h.as_raw());
            let (ws, _) = query_proc_mem(h.as_raw());
            let cpu = sample_cpu_pct(pid, h.as_raw());

            let (want_eco, want_low, thresh_mb, min_gap) = match role {
                ProcRole::Crashpad | ProcRole::Utility => (true, true, MB, 4u64),
                ProcRole::Audio => (false, !has_keep_awake, 16 * MB, 12u64),
                ProcRole::Extension => (cpu <= 4.0, false, 14 * MB, 10u64),
                ProcRole::Browser => (cpu <= 2.0, true, 10 * MB, 5u64),
                ProcRole::Gpu => {
                    if cpu > 25.0 {
                        (false, false, 24 * MB, 5u64)
                    } else {
                        (cpu <= 2.0, true, 10 * MB, 5u64)
                    }
                }
                ProcRole::Renderer => {
                    if cpu > 20.0 || has_keep_awake {
                        let low = !(has_keep_awake && cpu > 15.0);
                        (false, low, 28 * MB, 4u64)
                    } else {
                        (cpu <= 2.0, true, 12 * MB, 4u64)
                    }
                }
            };

            let prev_policy = policy_cache()
                .lock()
                .ok()
                .and_then(|m| m.get(&pid).copied());
            if has_set_info && prev_policy != Some((want_eco, want_low)) {
                if apply_eco_and_low_mem_handle(h.as_raw(), want_eco, want_low) {
                    if let Ok(mut m) = policy_cache().lock() {
                        m.insert(pid, (want_eco, want_low));
                    }
                    if want_eco {
                        eco_applied += 1;
                    }
                }
            } else if want_eco && prev_policy == Some((true, want_low)) {
                eco_applied += 1;
            }

            let did_trim = ws > thresh_mb
                && cooldown_ready(pid, min_gap)
                && SetProcessWorkingSetSizeEx(h.as_raw(), usize::MAX, usize::MAX, 0) != 0;
            if did_trim {
                mark_trimmed(pid);
                trimmed += 1;
                total_ws += ws / 4;
            } else {
                total_ws += ws;
                if role != ProcRole::Audio && ws > 5 * MB && candidates.len() < 32 {
                    candidates.push((pid, h, ws, cpu));
                }
            }
        }

        if total_ws > total_ws_budget {
            candidates.sort_by(|a, b| b.2.cmp(&a.2));
            for (pid, h, ws, cpu) in candidates {
                if total_ws <= total_ws_budget {
                    break;
                }
                let gap = if total_ws > 96 * MB {
                    2
                } else if cpu > 18.0 {
                    5
                } else {
                    3
                };
                if !cooldown_ready(pid, gap) {
                    continue;
                }
                if SetProcessWorkingSetSizeEx(h.as_raw(), usize::MAX, usize::MAX, 0) != 0 {
                    mark_trimmed(pid);
                    trimmed += 1;
                    total_ws = total_ws.saturating_sub((ws * 3) / 4);
                }
            }
        }
    }

    (trimmed, eco_applied)
}

/// Trims cold startup GDI/font/DLL initialization pages right after first paint
/// without EcoQoS-throttling the interactive UI process.
/// Returns `(trimmed_procs, ws_mb, priv_mb)`.
pub fn trim_startup_working_set() -> (usize, f64, f64) {
    let mut trimmed = 0usize;
    let own_pid = unsafe { GetCurrentProcessId() };
    unsafe {
        if SetProcessWorkingSetSizeEx(GetCurrentProcess(), usize::MAX, usize::MAX, 0) != 0 {
            mark_trimmed(own_pid);
            trimmed += 1;
        }
        for pid in child_pids() {
            if let Some(h) = OwnedHandle::from_raw(OpenProcess(
                PROCESS_SET_QUOTA | PROCESS_QUERY_LIMITED_INFORMATION,
                0,
                pid,
            )) {
                if SetProcessWorkingSetSizeEx(h.as_raw(), usize::MAX, usize::MAX, 0) != 0 {
                    mark_trimmed(pid);
                    trimmed += 1;
                }
            }
        }
    }
    let (ws, priv_u, _) = tree_memory_mb();
    (trimmed, ws, priv_u)
}

/// Runs a role-aware post-load working-set trim across the WebView2 process tree,
/// reclaiming cold V8/font/startup scratch pages while keeping active audio/video smooth.
/// Returns `(trimmed_procs, ws_mb, priv_mb)`.
#[allow(dead_code)]
pub fn trim_pro_after_load(has_keep_awake: bool) -> (usize, f64, f64) {
    let (trimmed, _eco) = adaptive_compress_tree(has_keep_awake);
    let (ws, priv_u, _) = tree_memory_mb();
    (trimmed, ws, priv_u)
}

/// Invokes Windows working-set trimming (`SetProcessWorkingSetSizeEx` -1, -1)
/// across the main process and all WebView2 child processes (manual compress).
pub fn trim_process_tree() -> usize {
    let mut trimmed = 0usize;
    unsafe {
        let own_pid = GetCurrentProcessId();
        if SetProcessWorkingSetSizeEx(GetCurrentProcess(), usize::MAX, usize::MAX, 0) != 0 {
            mark_trimmed(own_pid);
            trimmed += 1;
        }
        for pid in child_pids() {
            let mut has_set_info = true;
            let h = OwnedHandle::from_raw(OpenProcess(
                PROCESS_SET_QUOTA | PROCESS_SET_INFO | PROCESS_QUERY_LIMITED_INFORMATION,
                0,
                pid,
            ))
            .or_else(|| {
                has_set_info = false;
                OwnedHandle::from_raw(OpenProcess(
                    PROCESS_SET_QUOTA | PROCESS_QUERY_LIMITED_INFORMATION,
                    0,
                    pid,
                ))
            });
            if let Some(h) = h {
                if has_set_info && apply_eco_and_low_mem_handle(h.as_raw(), true, true) {
                    if let Ok(mut m) = policy_cache().lock() {
                        m.insert(pid, (true, true));
                    }
                }
                if SetProcessWorkingSetSizeEx(h.as_raw(), usize::MAX, usize::MAX, 0) != 0 {
                    mark_trimmed(pid);
                    trimmed += 1;
                }
            }
        }
    }
    trimmed
}

/// Runs aggressive working-set trimming + immediate re-measurement: returns `(trimmed, ws_mb, priv_mb)`.
pub fn trim_working_set_aggressive() -> (usize, f64, f64) {
    let trimmed = trim_process_tree();
    let (ws, priv_u, _) = tree_memory_mb();
    (trimmed, ws, priv_u)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tree_memory_nonzero() {
        let (ws, priv_u, cnt) = tree_memory_mb();
        assert!(cnt >= 1);
        assert!(ws > 0.1);
        assert!(priv_u > 0.1);
    }

    #[test]
    fn adaptive_compress_and_startup_trim_work() {
        let (_trimmed, _eco) = adaptive_compress_tree(false);
        let (startup_trimmed, ws, priv_u) = trim_startup_working_set();
        assert!(startup_trimmed >= 1);
        assert!(ws > 0.1 && priv_u > 0.1);
        let (_pt, pws, ppriv) = trim_pro_after_load(true);
        assert!(pws > 0.1 && ppriv > 0.1);

        let (rws, rpriv, rcnt) = tree_memory_with_roles(None);
        assert!(rcnt >= 1 && rws > 0.1 && rpriv > 0.1);
        let own_pid = unsafe { GetCurrentProcessId() };
        let (fws, fpriv, fcnt) = tree_memory_with_roles(Some(&[(own_pid, ProcRole::Browser)]));
        assert!(fcnt >= 1 && fws > 0.1 && fpriv > 0.1);
        let (_at, _ae) = adaptive_compress_with_roles(false, Some(&[]));
    }

    #[test]
    fn prune_dead_pids_clears_stale_entries() {
        let dead_pid = 999_991u32;
        if let Ok(mut m) = role_cache().lock() {
            m.insert(dead_pid, ProcRole::Crashpad);
        }
        if let Ok(mut m) = policy_cache().lock() {
            m.insert(dead_pid, (true, true));
        }
        let live = HashSet::new();
        prune_dead_pids(&live, 1234);
        assert!(role_cache().lock().unwrap().get(&dead_pid).is_none());
        assert!(policy_cache().lock().unwrap().get(&dead_pid).is_none());
    }

    #[test]
    fn unicode_string_decoder_handles_aligned_and_invalid_bounds() {
        let text: Vec<u16> = "test.exe".encode_utf16().collect();
        let hdr_size = std::mem::size_of::<UnicodeString>();
        let total = hdr_size + text.len() * 2;
        let words = total.div_ceil(8);
        let mut buf = vec![0u64; words];
        unsafe {
            let base = buf.as_mut_ptr() as *mut u8;
            let str_ptr = base.add(hdr_size) as *mut u16;
            std::ptr::copy_nonoverlapping(text.as_ptr(), str_ptr, text.len());
            let us = &mut *(buf.as_mut_ptr() as *mut UnicodeString);
            us.length = (text.len() * 2) as u16;
            us.maximum_length = us.length;
            us.buffer = str_ptr;
        }
        assert_eq!(decode_unicode_string_buf(&buf).as_deref(), Some("test.exe"));

        // Out-of-bounds buffer pointer rejected safely
        unsafe {
            let us = &mut *(buf.as_mut_ptr() as *mut UnicodeString);
            us.length = 200;
        }
        assert_eq!(decode_unicode_string_buf(&buf), None);
    }

    #[test]
    fn role_classification_works() {
        assert_eq!(classify_cmdline("msedgewebview2.exe --type=crashpad-handler"), ProcRole::Crashpad);
        assert_eq!(classify_cmdline("msedgewebview2.exe --type=gpu-process"), ProcRole::Gpu);
        assert_eq!(classify_cmdline("msedgewebview2.exe --type=renderer"), ProcRole::Renderer);
        assert_eq!(
            classify_cmdline("msedgewebview2.exe --type=renderer --extension-process"),
            ProcRole::Extension
        );
        assert_eq!(
            classify_cmdline("msedgewebview2.exe --type=utility --utility-sub-type=audio.mojom.AudioService"),
            ProcRole::Audio
        );
        assert_eq!(
            classify_cmdline("msedgewebview2.exe --type=utility --utility-sub-type=network.mojom.NetworkService"),
            ProcRole::Utility
        );
        assert_eq!(classify_cmdline("msedgewebview2.exe --embedded-browser-webview=1"), ProcRole::Browser);
    }

    #[test]
    fn system_mem_and_adaptive_oom_guard_work() {
        let info = system_memory_info();
        assert!(info.total_phys_mb > 512.0);
        assert!(info.avail_phys_mb >= 0.0);

        assert_eq!(recommended_v8_heap_mb(16_384.0), 640);
        assert_eq!(recommended_v8_heap_mb(8_192.0), 512);
        assert_eq!(recommended_v8_heap_mb(4_096.0), 384);
        assert_eq!(recommended_v8_heap_mb(2_048.0), 256);

        assert_eq!(recommended_renderer_limit(16_384.0), 3);
        assert_eq!(recommended_renderer_limit(4_096.0), 2);

        let t0 = Instant::now();
        let mut g = OomGuard::default();
        assert!(!g.in_relief(t0));
        assert_eq!(g.record_crash(t0), OomAction::AutoReload);
        assert!(g.in_relief(t0 + std::time::Duration::from_secs(10)));
        assert_eq!(
            g.record_crash(t0 + std::time::Duration::from_secs(5)),
            OomAction::AutoReload
        );
        assert_eq!(
            g.record_crash(t0 + std::time::Duration::from_secs(10)),
            OomAction::FallbackManual
        );
        assert!(g.in_relief(t0 + std::time::Duration::from_secs(100)));
        assert!(!g.in_relief(t0 + std::time::Duration::from_secs(140)));

        // Counter resets after the 60s crash window
        assert_eq!(
            g.record_crash(t0 + std::time::Duration::from_secs(80)),
            OomAction::AutoReload
        );
    }
}
