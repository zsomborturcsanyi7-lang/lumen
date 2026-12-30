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
    BELOW_NORMAL_PRIORITY_CLASS, GetCurrentProcess, GetCurrentProcessId, GetProcessTimes,
    NORMAL_PRIORITY_CLASS, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA,
    PROCESS_VM_READ, SetPriorityClass,
};

const PROCESS_TERMINATE_FLAG: u32 = 0x0001;
const PROCESS_SET_INFO: u32 = 0x0200;
const PROCESS_MEMORY_PRIORITY_CLASS: u32 = 0;
const PROCESS_POWER_THROTTLING_CLASS: u32 = 4;
const PROCESS_VM_COUNTERS: u32 = 3;
const PROCESS_COMMAND_LINE_INFORMATION: u32 = 60;
const MEMORY_PRIORITY_VERY_LOW: u32 = 1;
const MEMORY_PRIORITY_LOW: u32 = 2;
const MEMORY_PRIORITY_BELOW_NORMAL: u32 = 3;
const MEMORY_PRIORITY_NORMAL: u32 = 5;
const EXECUTION_SPEED_MASK: u32 = 0x1;
const IGNORE_TIMER_RESOLUTION_MASK: u32 = 0x4;
const ECO_FULL_MASK: u32 = EXECUTION_SPEED_MASK | IGNORE_TIMER_RESOLUTION_MASK;
const JOB_OBJECT_ASSOCIATE_COMPLETION_PORT: i32 = 7;
const JOB_OBJECT_NOTIFICATION_LIMIT_INFORMATION_2: i32 = 33;
const JOB_OBJECT_LIMIT_VIOLATION_INFORMATION_2: i32 = 34;
const JOB_OBJECT_LIMIT_JOB_MEMORY_HIGH: u32 = 0x0000_0200;
const JOB_OBJECT_MSG_NOTIFICATION_LIMIT: u32 = 11;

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

#[repr(C)]
struct VmCountersEx2 {
    peak_virtual_size: usize,
    virtual_size: usize,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
    private_usage: usize,
    private_working_set_size: usize,
    shared_commit_usage: u64,
}

#[repr(C)]
struct JobObjectAssociateCompletionPort {
    completion_key: *mut c_void,
    completion_port: HANDLE,
}

#[repr(C)]
struct JobObjectNotificationLimitInformation2 {
    io_read_bytes_limit: u64,
    io_write_bytes_limit: u64,
    per_job_user_time_limit: i64,
    job_high_memory_limit: u64,
    rate_control_tolerance: u32,
    rate_control_tolerance_interval: u32,
    limit_flags: u32,
    io_rate_control_tolerance: u32,
    job_low_memory_limit: u64,
    io_rate_control_tolerance_interval: u32,
    net_rate_control_tolerance: u32,
    net_rate_control_tolerance_interval: u32,
}

#[repr(C)]
struct JobObjectLimitViolationInformation2 {
    limit_flags: u32,
    violation_limit_flags: u32,
    io_read_bytes: u64,
    io_read_bytes_limit: u64,
    io_write_bytes: u64,
    io_write_bytes_limit: u64,
    per_job_user_time: i64,
    per_job_user_time_limit: i64,
    job_memory: u64,
    job_high_memory_limit: u64,
    rate_control_tolerance: u32,
    rate_control_tolerance_limit: u32,
    job_low_memory_limit: u64,
    io_rate_control_tolerance: u32,
    io_rate_control_tolerance_limit: u32,
    net_rate_control_tolerance: u32,
    net_rate_control_tolerance_limit: u32,
}

type FnSetProcessInformation = unsafe extern "system" fn(HANDLE, u32, *const c_void, u32) -> i32;
type FnNtQueryInformationProcess =
    unsafe extern "system" fn(HANDLE, u32, *mut c_void, u32, *mut u32) -> i32;
type FnGlobalMemoryStatusEx = unsafe extern "system" fn(*mut MemoryStatusEx) -> i32;
type FnCreateJobObjectW = unsafe extern "system" fn(*const c_void, *const u16) -> HANDLE;
type FnSetInformationJobObject =
    unsafe extern "system" fn(HANDLE, i32, *const c_void, u32) -> i32;
type FnQueryInformationJobObject =
    unsafe extern "system" fn(HANDLE, i32, *mut c_void, u32, *mut u32) -> i32;
type FnAssignProcessToJobObject = unsafe extern "system" fn(HANDLE, HANDLE) -> i32;
type FnCreateIoCompletionPort =
    unsafe extern "system" fn(HANDLE, HANDLE, usize, u32) -> HANDLE;
type FnGetQueuedCompletionStatus =
    unsafe extern "system" fn(HANDLE, *mut u32, *mut usize, *mut *mut c_void, u32) -> i32;

struct JobApi {
    create_job: FnCreateJobObjectW,
    set_info: FnSetInformationJobObject,
    query_info: FnQueryInformationJobObject,
    assign_proc: FnAssignProcessToJobObject,
    create_iocp: FnCreateIoCompletionPort,
    get_queued: FnGetQueuedCompletionStatus,
}

struct JobGuardState {
    job: isize,
    assigned: HashSet<u32>,
    limit_bytes: u64,
}

/// Exact Task Manager memory breakdown across our own process tree.
#[derive(Clone, Copy, Debug, Default)]
pub struct TreeMemStats {
    /// Task Manager "Memory" column (`VM_COUNTERS_EX2.PrivateWorkingSetSize`).
    pub priv_ws_mb: f64,
    /// Full resident working set including shared DLL/GPU pages.
    #[allow(dead_code)]
    pub total_ws_mb: f64,
    /// Private commit charge (`PrivateUsage`).
    pub priv_commit_mb: f64,
    pub procs: usize,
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
static POLICY_CACHE: OnceLock<Mutex<HashMap<u32, (u32, u32, u32)>>> = OnceLock::new();
static JOB_API: OnceLock<Option<JobApi>> = OnceLock::new();
static JOB_GUARD: OnceLock<Mutex<Option<JobGuardState>>> = OnceLock::new();

fn job_api() -> Option<&'static JobApi> {
    JOB_API
        .get_or_init(|| unsafe {
            let name: Vec<u16> = "kernel32.dll\0".encode_utf16().collect();
            let h = GetModuleHandleW(name.as_ptr());
            if h.is_null() {
                return None;
            }
            Some(JobApi {
                create_job: std::mem::transmute::<_, FnCreateJobObjectW>(GetProcAddress(
                    h,
                    b"CreateJobObjectW\0".as_ptr(),
                )?),
                set_info: std::mem::transmute::<_, FnSetInformationJobObject>(GetProcAddress(
                    h,
                    b"SetInformationJobObject\0".as_ptr(),
                )?),
                query_info: std::mem::transmute::<_, FnQueryInformationJobObject>(GetProcAddress(
                    h,
                    b"QueryInformationJobObject\0".as_ptr(),
                )?),
                assign_proc: std::mem::transmute::<_, FnAssignProcessToJobObject>(GetProcAddress(
                    h,
                    b"AssignProcessToJobObject\0".as_ptr(),
                )?),
                create_iocp: std::mem::transmute::<_, FnCreateIoCompletionPort>(GetProcAddress(
                    h,
                    b"CreateIoCompletionPort\0".as_ptr(),
                )?),
                get_queued: std::mem::transmute::<_, FnGetQueuedCompletionStatus>(GetProcAddress(
                    h,
                    b"GetQueuedCompletionStatus\0".as_ptr(),
                )?),
            })
        })
        .as_ref()
}

fn job_guard_slot() -> &'static Mutex<Option<JobGuardState>> {
    JOB_GUARD.get_or_init(|| Mutex::new(None))
}

unsafe fn set_job_mem_high_limit(api: &JobApi, job: HANDLE, limit_bytes: u64) -> bool {
    let mut info: JobObjectNotificationLimitInformation2 = unsafe { std::mem::zeroed() };
    info.limit_flags = JOB_OBJECT_LIMIT_JOB_MEMORY_HIGH;
    info.job_high_memory_limit = limit_bytes;
    unsafe {
        (api.set_info)(
            job,
            JOB_OBJECT_NOTIFICATION_LIMIT_INFORMATION_2,
            &info as *const _ as *const c_void,
            std::mem::size_of::<JobObjectNotificationLimitInformation2>() as u32,
        ) != 0
    }
}

/// Starts a non-killing Windows Job Object soft memory watcher (IOCP-blocked, zero polling CPU)
/// over WebView2 child processes ONLY (never assigns `lumen.exe`). Calls `on_limit(commit_mb)`
/// when child private commit crosses `limit_mb`, debounced to at most once every 10 seconds.
#[allow(dead_code)]
pub fn start_job_mem_guard(limit_mb: u64, on_limit: impl Fn(u64) + Send + 'static) -> bool {
    let Some(api) = job_api() else {
        return false;
    };
    if std::mem::size_of::<JobObjectNotificationLimitInformation2>() != 72
        || std::mem::size_of::<JobObjectLimitViolationInformation2>() != 104
    {
        return false;
    }
    let limit_bytes = limit_mb.clamp(256, 32_768).saturating_mul(1024 * 1024);
    let Ok(mut slot) = job_guard_slot().lock() else {
        return false;
    };
    if let Some(ref mut existing) = *slot {
        if existing.limit_bytes != limit_bytes {
            let ok = unsafe { set_job_mem_high_limit(api, existing.job as HANDLE, limit_bytes) };
            if ok {
                existing.limit_bytes = limit_bytes;
            }
            return ok;
        }
        return true;
    }
    unsafe {
        let job = (api.create_job)(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return false;
        }
        let iocp = (api.create_iocp)(-1isize as HANDLE, std::ptr::null_mut(), 0, 1);
        if iocp.is_null() {
            CloseHandle(job);
            return false;
        }
        let assoc = JobObjectAssociateCompletionPort {
            completion_key: 1usize as *mut c_void,
            completion_port: iocp,
        };
        if (api.set_info)(
            job,
            JOB_OBJECT_ASSOCIATE_COMPLETION_PORT,
            &assoc as *const _ as *const c_void,
            std::mem::size_of::<JobObjectAssociateCompletionPort>() as u32,
        ) == 0
            || !set_job_mem_high_limit(api, job, limit_bytes)
        {
            CloseHandle(iocp);
            CloseHandle(job);
            return false;
        }
        let job_raw = job as isize;
        let iocp_raw = iocp as isize;
        let spawned = std::thread::Builder::new()
            .name("lumen-job-mem".into())
            .spawn(move || {
                let mut last_fire: Option<Instant> = None;
                loop {
                    let mut msg: u32 = 0;
                    let mut key: usize = 0;
                    let mut overlapped: *mut c_void = std::ptr::null_mut();
                    let ok = (api.get_queued)(
                        iocp_raw as HANDLE,
                        &mut msg,
                        &mut key,
                        &mut overlapped,
                        u32::MAX,
                    );
                    if ok == 0 {
                        break;
                    }
                    if msg == JOB_OBJECT_MSG_NOTIFICATION_LIMIT && key == 1 {
                        let mut viol: JobObjectLimitViolationInformation2 = std::mem::zeroed();
                        let mut ret: u32 = 0;
                        let q_ok = (api.query_info)(
                            job_raw as HANDLE,
                            JOB_OBJECT_LIMIT_VIOLATION_INFORMATION_2,
                            &mut viol as *mut _ as *mut c_void,
                            std::mem::size_of::<JobObjectLimitViolationInformation2>() as u32,
                            &mut ret,
                        );
                        let now = Instant::now();
                        let ready = last_fire
                            .is_none_or(|t| now.saturating_duration_since(t).as_secs() >= 10);
                        if q_ok != 0
                            && (viol.violation_limit_flags & JOB_OBJECT_LIMIT_JOB_MEMORY_HIGH) != 0
                            && ready
                        {
                            last_fire = Some(now);
                            on_limit(viol.job_memory / (1024 * 1024));
                        }
                        if let Ok(g) = job_guard_slot().lock() {
                            if let Some(ref st) = *g {
                                let _ = set_job_mem_high_limit(
                                    api,
                                    st.job as HANDLE,
                                    st.limit_bytes,
                                );
                            }
                        }
                    }
                }
            });
        if spawned.is_err() {
            CloseHandle(iocp);
            CloseHandle(job);
            return false;
        }
        *slot = Some(JobGuardState {
            job: job_raw,
            assigned: HashSet::new(),
            limit_bytes,
        });
    }
    true
}

/// Assigns a WebView2 child PID (never `lumen.exe`) to the soft-notification Job Object.
pub fn assign_child_to_job(pid: u32) -> bool {
    let own_pid = unsafe { GetCurrentProcessId() };
    if pid == 0 || pid == own_pid {
        return false;
    }
    let Some(api) = job_api() else {
        return false;
    };
    let job_raw = {
        let Ok(mut slot) = job_guard_slot().lock() else {
            return false;
        };
        let Some(ref mut st) = *slot else {
            return false;
        };
        if st.assigned.contains(&pid) {
            return true;
        }
        if st.assigned.len() > 256 {
            st.assigned.clear();
        }
        st.job
    };
    let Some(h) = OwnedHandle::from_raw(unsafe {
        OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE_FLAG, 0, pid)
    }) else {
        return false;
    };
    let ok = unsafe { (api.assign_proc)(job_raw as HANDLE, h.as_raw()) != 0 };
    if ok {
        if let Ok(mut slot) = job_guard_slot().lock() {
            if let Some(ref mut st) = *slot {
                st.assigned.insert(pid);
            }
        }
    }
    ok
}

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

fn policy_cache() -> &'static Mutex<HashMap<u32, (u32, u32, u32)>> {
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

unsafe fn apply_tiered_policy_handle(
    h: HANDLE,
    eco_state_mask: u32,
    mem_prio: u32,
    prio_class: u32,
) -> bool {
    let mut ok = false;
    if let Some(set_fn) = set_proc_info_fn() {
        let pri = MemoryPriorityInfo {
            memory_priority: mem_prio,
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
            control_mask: ECO_FULL_MASK,
            state_mask: eco_state_mask & ECO_FULL_MASK,
        };
        let ok2 = unsafe {
            set_fn(
                h,
                PROCESS_POWER_THROTTLING_CLASS,
                &eco as *const _ as *const c_void,
                std::mem::size_of::<PowerThrottlingState>() as u32,
            ) != 0
        };
        ok = ok1 || ok2;
    }
    if prio_class != 0 {
        let ok3 = unsafe { SetPriorityClass(h, prio_class) != 0 };
        ok = ok || ok3;
    }
    ok
}

unsafe fn apply_eco_and_low_mem_handle(h: HANDLE, enable_eco: bool, low_mem: bool) -> bool {
    unsafe {
        apply_tiered_policy_handle(
            h,
            if enable_eco { ECO_FULL_MASK } else { 0 },
            if low_mem {
                MEMORY_PRIORITY_VERY_LOW
            } else {
                MEMORY_PRIORITY_NORMAL
            },
            0,
        )
    }
}

fn tiered_role_policy(role: ProcRole, cpu: f64, has_keep_awake: bool) -> (u32, u32, u32, usize, u64) {
    // Returns (eco_state_mask, mem_prio, prio_class, trim_thresh_bytes, min_trim_gap_secs).
    // Never assigns IDLE priority class to Browser/Network/Audio to prevent IPC priority inversion.
    const MB: usize = 1024 * 1024;
    match role {
        ProcRole::Crashpad | ProcRole::Utility => (
            ECO_FULL_MASK,
            MEMORY_PRIORITY_VERY_LOW,
            BELOW_NORMAL_PRIORITY_CLASS,
            MB,
            4,
        ),
        ProcRole::Audio => (0, MEMORY_PRIORITY_NORMAL, NORMAL_PRIORITY_CLASS, 16 * MB, 12),
        ProcRole::Extension => {
            if cpu <= 4.0 {
                (
                    ECO_FULL_MASK,
                    MEMORY_PRIORITY_LOW,
                    BELOW_NORMAL_PRIORITY_CLASS,
                    14 * MB,
                    10,
                )
            } else {
                (0, MEMORY_PRIORITY_NORMAL, NORMAL_PRIORITY_CLASS, 24 * MB, 10)
            }
        }
        ProcRole::Browser => {
            if cpu <= 2.0 {
                (
                    ECO_FULL_MASK,
                    MEMORY_PRIORITY_BELOW_NORMAL,
                    NORMAL_PRIORITY_CLASS,
                    12 * MB,
                    6,
                )
            } else {
                (0, MEMORY_PRIORITY_NORMAL, NORMAL_PRIORITY_CLASS, 28 * MB, 6)
            }
        }
        ProcRole::Gpu => {
            if cpu > 20.0 {
                (0, MEMORY_PRIORITY_NORMAL, NORMAL_PRIORITY_CLASS, 32 * MB, 6)
            } else {
                (
                    if cpu <= 2.0 { ECO_FULL_MASK } else { 0 },
                    MEMORY_PRIORITY_BELOW_NORMAL,
                    NORMAL_PRIORITY_CLASS,
                    16 * MB,
                    6,
                )
            }
        }
        ProcRole::Renderer => {
            if cpu > 20.0 || has_keep_awake {
                (0, MEMORY_PRIORITY_NORMAL, NORMAL_PRIORITY_CLASS, 48 * MB, 6)
            } else if cpu <= 2.0 {
                (
                    ECO_FULL_MASK,
                    MEMORY_PRIORITY_LOW,
                    BELOW_NORMAL_PRIORITY_CLASS,
                    12 * MB,
                    4,
                )
            } else {
                (
                    0,
                    MEMORY_PRIORITY_BELOW_NORMAL,
                    NORMAL_PRIORITY_CLASS,
                    24 * MB,
                    5,
                )
            }
        }
    }
}

/// Sets Windows EcoQoS (`EXECUTION_SPEED | IGNORE_TIMER_RESOLUTION`) and/or `MEMORY_PRIORITY`
/// for a process (`pid == 0` means self).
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
        let pol = (
            if enable_eco { ECO_FULL_MASK } else { 0 },
            if low_mem {
                MEMORY_PRIORITY_VERY_LOW
            } else {
                MEMORY_PRIORITY_NORMAL
            },
            0,
        );
        if let Ok(mut map) = policy_cache().lock() {
            map.insert(pid, pol);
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

/// Queries `(priv_ws, total_ws, priv_commit)` bytes in one syscall via
/// `NtQueryInformationProcess(ProcessVmCounters)` (`VM_COUNTERS_EX2`), matching Task Manager's
/// "Memory" column (`PrivateWorkingSetSize`) with fallback to `K32GetProcessMemoryInfo`.
unsafe fn query_proc_mem_detailed(h: HANDLE) -> (usize, usize, usize) {
    if let Some(nt_fn) = nt_query_proc_fn() {
        let mut vmc: VmCountersEx2 = unsafe { std::mem::zeroed() };
        let mut ret_len: u32 = 0;
        let sz = std::mem::size_of::<VmCountersEx2>() as u32;
        if sz == 112 {
            let status = unsafe {
                nt_fn(
                    h,
                    PROCESS_VM_COUNTERS,
                    &mut vmc as *mut VmCountersEx2 as *mut c_void,
                    sz,
                    &mut ret_len,
                )
            };
            if status >= 0 && ret_len >= sz {
                return (
                    vmc.private_working_set_size,
                    vmc.working_set_size,
                    vmc.private_usage,
                );
            }
        }
    }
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
        (pmc.WorkingSetSize, pmc.WorkingSetSize, pmc.PrivateUsage)
    } else {
        (0, 0, 0)
    }
}

unsafe fn query_proc_mem(h: HANDLE) -> (usize, usize) {
    let (priv_ws, total_ws, _priv_commit) = unsafe { query_proc_mem_detailed(h) };
    (total_ws, priv_ws)
}

/// Samples exact Task Manager memory stats across the process tree using WebView2-supplied
/// PIDs/roles when available (zero `CreateToolhelp32Snapshot`).
pub fn tree_memory_detailed_with_roles(known: Option<&[(u32, ProcRole)]>) -> TreeMemStats {
    let own_pid = unsafe { GetCurrentProcessId() };
    let mut total_priv_ws: usize = 0;
    let mut total_ws: usize = 0;
    let mut total_priv_commit: usize = 0;
    let mut count = 0usize;
    let mut seen = HashSet::new();
    seen.insert(own_pid);

    let pid_iter: Vec<u32> = match known.filter(|r| !r.is_empty()) {
        Some(roles) => roles.iter().map(|&(pid, _)| pid).collect(),
        None => child_pids(),
    };
    let used_roles = known.is_some_and(|r| !r.is_empty());

    unsafe {
        let (pws, tws, pcom) = query_proc_mem_detailed(GetCurrentProcess());
        total_priv_ws += pws;
        total_ws += tws;
        total_priv_commit += pcom;
        count += 1;

        for pid in pid_iter {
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
                let (kpws, ktws, kpcom) = query_proc_mem_detailed(h.as_raw());
                if ktws > 0 || kpcom > 0 || kpws > 0 {
                    total_priv_ws += kpws;
                    total_ws += ktws;
                    total_priv_commit += kpcom;
                    count += 1;
                }
            }
        }
    }
    if used_roles && count <= 1 {
        return tree_memory_detailed_with_roles(None);
    }
    const MB: f64 = 1024.0 * 1024.0;
    TreeMemStats {
        priv_ws_mb: total_priv_ws as f64 / MB,
        total_ws_mb: total_ws as f64 / MB,
        priv_commit_mb: total_priv_commit as f64 / MB,
        procs: count,
    }
}

/// Samples real-time memory across the whole process tree (browser + WebView2 children).
/// Returns `(priv_ws_mb, priv_commit_mb, process_count)` — `priv_ws_mb` matches Task Manager.
pub fn tree_memory_mb() -> (f64, f64, usize) {
    let s = tree_memory_detailed_with_roles(None);
    (s.priv_ws_mb, s.priv_commit_mb, s.procs)
}

/// Samples real-time memory across the process tree using WebView2-supplied PIDs/roles
/// when available (zero `CreateToolhelp32Snapshot`), falling back to `tree_memory_mb()`.
/// Returns `(priv_ws_mb, priv_commit_mb, process_count)`.
#[allow(dead_code)]
pub fn tree_memory_with_roles(known: Option<&[(u32, ProcRole)]>) -> (f64, f64, usize) {
    let s = tree_memory_detailed_with_roles(known);
    (s.priv_ws_mb, s.priv_commit_mb, s.procs)
}

fn adaptive_compress_impl(
    has_keep_awake: bool,
    known: Option<&[(u32, ProcRole)]>,
    allow_active_trim: bool,
) -> (usize, usize) {
    const MB: usize = 1024 * 1024;
    let mem_load = system_memory_info().load_pct;
    let pressure_trim = allow_active_trim || mem_load >= 85;
    let total_ws_budget: usize = if has_keep_awake { 192 * MB } else { 96 * MB };
    let mut trimmed = 0usize;
    let mut eco_applied = 0usize;
    let mut total_ws = 0usize;

    let own_pid = unsafe { GetCurrentProcessId() };
    let role_list: Vec<(u32, Option<ProcRole>)> = match known.filter(|r| !r.is_empty()) {
        Some(roles) => roles
            .iter()
            .filter(|&&(pid, _)| pid != own_pid)
            .map(|&(pid, r)| (pid, Some(r)))
            .collect(),
        None => child_pids().into_iter().map(|pid| (pid, None)).collect(),
    };
    let live_set: HashSet<u32> = role_list.iter().map(|&(pid, _)| pid).collect();
    if known.is_some_and(|r| !r.is_empty()) && live_set.is_empty() {
        return adaptive_compress_impl(has_keep_awake, None, allow_active_trim);
    }
    prune_dead_pids(&live_set, own_pid);

    unsafe {
        // Avoid trimming interactive `lumen.exe` on routine ticks (prevents caret-blink re-faults).
        let (own_ws, _) = query_proc_mem(GetCurrentProcess());
        if pressure_trim
            && own_ws > 12 * MB
            && cooldown_ready(own_pid, 10)
            && SetProcessWorkingSetSizeEx(GetCurrentProcess(), usize::MAX, usize::MAX, 0) != 0
        {
            mark_trimmed(own_pid);
            trimmed += 1;
            total_ws += own_ws / 4;
        } else {
            total_ws += own_ws;
        }

        if role_list.is_empty() {
            return (trimmed, eco_applied);
        }

        let mut seen = HashSet::with_capacity(role_list.len() + 1);
        seen.insert(own_pid);
        let mut candidates: Vec<(u32, OwnedHandle, usize, f64)> = Vec::new();
        for (pid, hint_role) in role_list {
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
            let role = match hint_role {
                Some(r) if r != ProcRole::Utility => r,
                _ => proc_role(pid, h.as_raw()),
            };
            let (ws, _) = query_proc_mem(h.as_raw());
            let cpu = sample_cpu_pct(pid, h.as_raw());
            let (want_eco, want_prio, want_class, thresh_mb, min_gap) =
                tiered_role_policy(role, cpu, has_keep_awake);
            let want_tuple = (want_eco, want_prio, want_class);

            let prev_policy = policy_cache()
                .lock()
                .ok()
                .and_then(|m| m.get(&pid).copied());
            if has_set_info && prev_policy != Some(want_tuple) {
                if apply_tiered_policy_handle(h.as_raw(), want_eco, want_prio, want_class) {
                    if let Ok(mut m) = policy_cache().lock() {
                        m.insert(pid, want_tuple);
                    }
                    if want_eco != 0 {
                        eco_applied += 1;
                    }
                }
            } else if want_eco != 0 && prev_policy == Some(want_tuple) {
                eco_applied += 1;
            }

            // Per #79/#80: trim working set ONLY on Crashpad/Utility, suspended tabs, or OS/Job pressure.
            let can_trim = pressure_trim || matches!(role, ProcRole::Crashpad | ProcRole::Utility);
            let did_trim = can_trim
                && role != ProcRole::Audio
                && !(has_keep_awake && role == ProcRole::Renderer && cpu > 15.0)
                && ws > thresh_mb
                && cooldown_ready(pid, min_gap)
                && SetProcessWorkingSetSizeEx(h.as_raw(), usize::MAX, usize::MAX, 0) != 0;
            if did_trim {
                mark_trimmed(pid);
                trimmed += 1;
                total_ws += ws / 4;
            } else {
                total_ws += ws;
                if pressure_trim
                    && role != ProcRole::Audio
                    && !(has_keep_awake && role == ProcRole::Renderer && cpu > 15.0)
                    && ws > 8 * MB
                    && candidates.len() < 32
                {
                    candidates.push((pid, h, ws, cpu));
                }
            }
        }

        if pressure_trim && total_ws > total_ws_budget {
            candidates.sort_by(|a, b| b.2.cmp(&a.2));
            for (pid, h, ws, cpu) in candidates {
                if total_ws <= total_ws_budget {
                    break;
                }
                let gap = if total_ws > 128 * MB {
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

/// Role-aware adaptive OS policy pass (tiered `MemoryPriority`, `PowerThrottling` `0x5`,
/// `BELOW_NORMAL` priority class on idle helpers/bg renderers). Trims active working sets
/// ONLY under OS memory pressure (`load_pct >= 85`).
pub fn adaptive_compress_with_roles(
    has_keep_awake: bool,
    known: Option<&[(u32, ProcRole)]>,
) -> (usize, usize) {
    adaptive_compress_impl(has_keep_awake, known, false)
}

/// Aggressive working-set trim pass intended strictly for post-suspend (`on_suspended`),
/// tab discard, or Job Object soft-limit notifications (`#80`).
pub fn compress_on_pressure(
    has_keep_awake: bool,
    known: Option<&[(u32, ProcRole)]>,
) -> (usize, usize) {
    adaptive_compress_impl(has_keep_awake, known, true)
}

/// Role-aware, budget-driven adaptive OS memory policy (falls back to ToolHelp snapshot).
/// Returns `(trimmed_procs, eco_applied_procs)`.
pub fn adaptive_compress_tree(has_keep_awake: bool) -> (usize, usize) {
    adaptive_compress_impl(has_keep_awake, None, false)
}

/// Trims cold startup GDI/font/DLL initialization pages right after first paint
/// without EcoQoS-throttling the interactive UI process.
/// Returns `(trimmed_procs, ws_mb, priv_mb)`.
#[allow(dead_code)]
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
                        m.insert(pid, (ECO_FULL_MASK, MEMORY_PRIORITY_VERY_LOW, 0));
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
    fn os_struct_layouts_match_win11_x64() {
        assert_eq!(std::mem::size_of::<VmCountersEx2>(), 112);
        assert_eq!(
            std::mem::size_of::<JobObjectNotificationLimitInformation2>(),
            72
        );
        assert_eq!(
            std::mem::size_of::<JobObjectLimitViolationInformation2>(),
            104
        );
        assert_eq!(std::mem::size_of::<JobObjectAssociateCompletionPort>(), 16);
        let d = tree_memory_detailed_with_roles(None);
        assert!(d.procs >= 1);
        assert!(d.total_ws_mb >= d.priv_ws_mb);
        assert!(d.priv_commit_mb > 0.1);
        // Must never assign self to Job Object.
        let own_pid = unsafe { GetCurrentProcessId() };
        assert!(!assign_child_to_job(own_pid));
        assert!(!assign_child_to_job(0));
    }

    #[test]
    fn prune_dead_pids_clears_stale_entries() {
        let dead_pid = 999_991u32;
        if let Ok(mut m) = role_cache().lock() {
            m.insert(dead_pid, ProcRole::Crashpad);
        }
        if let Ok(mut m) = policy_cache().lock() {
            m.insert(dead_pid, (ECO_FULL_MASK, MEMORY_PRIORITY_VERY_LOW, BELOW_NORMAL_PRIORITY_CLASS));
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
