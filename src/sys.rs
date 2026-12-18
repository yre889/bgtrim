// sys.rs —— Win32 直调：内存读数、进程枚举、工作集收缩

use std::collections::HashMap;
use std::ffi::OsString;
use std::mem::size_of;
use std::os::windows::ffi::OsStringExt;
use std::thread;
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, FILETIME, HANDLE, INVALID_HANDLE_VALUE, ERROR_ALREADY_EXISTS,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::ProcessStatus::{
    GetPerformanceInfo, K32EmptyWorkingSet, K32GetProcessMemoryInfo, PERFORMANCE_INFORMATION,
    PROCESS_MEMORY_COUNTERS,
};
use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, GetProcessTimes, OpenProcess, SetEvent, WaitForSingleObject,
    INFINITE, PROCESS_QUERY_INFORMATION, PROCESS_SET_QUOTA,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetForegroundWindow, GetWindowRect, GetWindowTextLengthW, GetWindowThreadProcessId,
    IsIconic, SetForegroundWindow, ShowWindow, SW_HIDE, SW_RESTORE, SW_SHOW,
};
use windows_sys::Win32::Foundation::RECT;

pub const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

/// 绝不触碰的进程
pub const PROTECTED: &[&str] = &[
    "system", "registry", "memory compression", "smss.exe", "csrss.exe", "wininit.exe",
    "winlogon.exe", "services.exe", "lsass.exe", "svchost.exe", "fontdrvhost.exe", "dwm.exe",
    "explorer.exe", "sihost.exe", "ctfmon.exe", "taskhostw.exe", "msmpeng.exe", "nissrv.exe",
    "securityhealthservice.exe", "securityhealthsystray.exe", "searchindexer.exe", "searchhost.exe",
    "startmenuexperiencehost.exe", "shellexperiencehost.exe", "textinputhost.exe",
    "applicationframehost.exe", "runtimebroker.exe", "wmiprvse.exe", "spoolsv.exe", "audiodg.exe",
    "tiworker.exe", "trustedinstaller.exe", "msiexec.exe", "conhost.exe", "openconsole.exe",
    "windowsterminal.exe", "powershell.exe", "pwsh.exe", "cmd.exe", "bgtrim-ui.exe", "bgtrim.exe",
    "argus.exe", "argus-service.exe", "argus-taskmgr-ui.exe", "argus-launcher.exe",
    "argus-taskmgr-launcher.exe",
];

pub fn is_protected(name: &str) -> bool {
    PROTECTED.contains(&name.to_ascii_lowercase().as_str())
}

#[derive(Clone, Copy, Default)]
pub struct MemInfo {
    pub total: f64,
    pub avail: f64,
    pub commit: f64,
    pub limit: f64,
    pub process_count: u32,
}

impl MemInfo {
    pub fn used(&self) -> f64 {
        (self.total - self.avail).max(0.0)
    }
    pub fn avail_pct(&self) -> f64 {
        if self.total > 0.0 {
            self.avail / self.total * 100.0
        } else {
            0.0
        }
    }
}

pub fn mem_info() -> MemInfo {
    let mut pi: PERFORMANCE_INFORMATION = unsafe { std::mem::zeroed() };
    pi.cb = size_of::<PERFORMANCE_INFORMATION>() as u32;
    let ok = unsafe { GetPerformanceInfo(&mut pi, pi.cb) };
    if ok == 0 {
        return MemInfo::default();
    }
    let page = pi.PageSize as f64;
    MemInfo {
        total: pi.PhysicalTotal as f64 * page,
        avail: pi.PhysicalAvailable as f64 * page,
        commit: pi.CommitTotal as f64 * page,
        limit: pi.CommitLimit as f64 * page,
        process_count: pi.ProcessCount as u32,
    }
}

#[derive(Clone)]
pub struct ProcRow {
    pub pid: u32,
    pub name: String,
    pub ws: u64,
    pub cpu: f64,
    pub protected: bool,
    pub foreground: bool,
}

#[derive(Clone, Default)]
pub struct TrimResult {
    #[allow(dead_code)]
    pub pid: u32,
    pub before: u64,
    pub after: u64,
    pub ok: bool,
}

impl TrimResult {
    pub fn saved(&self) -> u64 {
        self.before.saturating_sub(self.after)
    }
}

fn filetime_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64
}

fn cpu_time(h: HANDLE) -> Option<u64> {
    unsafe {
        let mut c: FILETIME = std::mem::zeroed();
        let mut e: FILETIME = std::mem::zeroed();
        let mut k: FILETIME = std::mem::zeroed();
        let mut u: FILETIME = std::mem::zeroed();
        if GetProcessTimes(h, &mut c, &mut e, &mut k, &mut u) == 0 {
            return None;
        }
        Some(filetime_u64(k) + filetime_u64(u))
    }
}

fn working_set(h: HANDLE) -> Option<u64> {
    unsafe {
        let mut pmc: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        pmc.cb = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        if K32GetProcessMemoryInfo(h, &mut pmc, pmc.cb) == 0 {
            None
        } else {
            Some(pmc.WorkingSetSize as u64)
        }
    }
}

fn open(pid: u32) -> Option<HANDLE> {
    let h = unsafe { OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_SET_QUOTA, 0, pid) };
    if h.is_null() {
        None
    } else {
        Some(h)
    }
}

fn snapshot() -> Vec<(u32, String)> {
    let mut out = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap, &mut entry);
        while ok != 0 {
            let name = OsString::from_wide(&entry.szExeFile)
                .to_string_lossy()
                .trim_end_matches('\0')
                .to_string();
            out.push((entry.th32ProcessID, name));
            ok = Process32NextW(snap, &mut entry);
        }
        CloseHandle(snap);
    }
    out
}

pub fn foreground_pid() -> u32 {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() {
            return 0;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        pid
    }
}

fn session_of(pid: u32) -> Option<u32> {
    let mut sid = 0u32;
    if unsafe { ProcessIdToSessionId(pid, &mut sid) } == 0 {
        None
    } else {
        Some(sid)
    }
}

pub fn my_session() -> u32 {
    session_of(std::process::id()).unwrap_or(1)
}

/// 枚举进程并计算相对上次采样的 CPU 占用
pub fn list_processes(prev: &HashMap<u32, u64>, dt_secs: f64) -> (Vec<ProcRow>, HashMap<u32, u64>) {
    let cores = thread::available_parallelism().map(|n| n.get()).unwrap_or(8) as f64;
    let fg = foreground_pid();
    let sid = my_session();
    let me = std::process::id();
    let mut rows = Vec::new();
    let mut now_map = HashMap::new();

    for (pid, name) in snapshot() {
        if pid <= 4 || pid == me {
            continue;
        }
        if let Some(s) = session_of(pid) {
            if s != sid {
                continue;
            }
        }
        let Some(h) = open(pid) else { continue };
        let ws = working_set(h).unwrap_or(0);
        let t = cpu_time(h);
        unsafe { CloseHandle(h) };

        let cpu = match (t, prev.get(&pid)) {
            (Some(t1), Some(t0)) if dt_secs > 0.05 => {
                let delta = t1.saturating_sub(*t0) as f64 / 10_000_000.0;
                (delta / dt_secs / cores * 100.0).clamp(0.0, 100.0)
            }
            _ => 0.0,
        };
        if let Some(t1) = t {
            now_map.insert(pid, t1);
        }

        rows.push(ProcRow {
            pid,
            name: name.clone(),
            ws,
            cpu,
            protected: is_protected(&name),
            foreground: pid == fg,
        });
    }

    rows.sort_by(|a, b| b.ws.cmp(&a.ws));
    (rows, now_map)
}

/// 本进程工作集（MB）
pub fn self_mb() -> f32 {
    let h = unsafe { GetCurrentProcess() };
    working_set(h).map(|w| w as f32 / 1048576.0).unwrap_or(0.0)
}

/// 把自己交还给系统（定期调用，压低常驻占用）
pub fn trim_self() {
    unsafe {
        K32EmptyWorkingSet(GetCurrentProcess());
    }
}

// ---------- 开机自启（HKCU\...\Run） ----------

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "bgtrim";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn open_run(access: u32) -> Option<HKEY> {
    let sub = wide(RUN_KEY);
    let mut key: HKEY = std::ptr::null_mut();
    let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, access, &mut key) };
    if rc == 0 {
        Some(key)
    } else {
        None
    }
}

pub fn autostart_enabled() -> bool {
    match open_run(KEY_QUERY_VALUE) {
        Some(key) => {
            let name = wide(RUN_VALUE);
            let rc = unsafe {
                RegQueryValueExW(
                    key,
                    name.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            unsafe { RegCloseKey(key) };
            rc == 0
        }
        None => false,
    }
}

pub fn set_autostart(enable: bool) -> bool {
    let Some(key) = open_run(KEY_SET_VALUE) else {
        return false;
    };
    let name = wide(RUN_VALUE);
    let ok = if enable {
        let exe = std::env::current_exe()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let data = wide(&format!("\"{}\"", exe));
        let bytes = (data.len() * 2) as u32;
        unsafe {
            RegSetValueExW(
                key,
                name.as_ptr(),
                0,
                REG_SZ,
                data.as_ptr() as *const u8,
                bytes,
            ) == 0
        }
    } else {
        unsafe { RegDeleteValueW(key, name.as_ptr()) == 0 }
    };
    unsafe { RegCloseKey(key) };
    ok
}

/// 收缩单个进程工作集，返回收缩前后占用
pub fn trim(pid: u32) -> Option<TrimResult> {
    let h = open(pid)?;
    let before = working_set(h)?;
    let ok = unsafe { K32EmptyWorkingSet(h) } != 0;
    thread::sleep(Duration::from_millis(60));
    let after = working_set(h).unwrap_or(before);
    unsafe { CloseHandle(h) };
    Some(TrimResult {
        pid,
        before,
        after,
        ok,
    })
}

// ---------- 主窗口显示/隐藏（直接走 Win32，避免 winit 隐藏后不再重绘） ----------

static MAIN_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
static BEST_AREA: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

unsafe extern "system" fn find_cb(hwnd: *mut std::ffi::c_void, _l: isize) -> i32 {
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, &mut pid);
    if pid != std::process::id() || GetWindowTextLengthW(hwnd) == 0 {
        return 1;
    }
    let mut r: RECT = std::mem::zeroed();
    if GetWindowRect(hwnd, &mut r) == 0 {
        return 1;
    }
    let area = (r.right - r.left) as i64 * (r.bottom - r.top) as i64;
    if area > BEST_AREA.load(std::sync::atomic::Ordering::SeqCst) {
        BEST_AREA.store(area, std::sync::atomic::Ordering::SeqCst);
        MAIN_HWND.store(hwnd as isize, std::sync::atomic::Ordering::SeqCst);
    }
    1
}

fn main_hwnd() -> Option<*mut std::ffi::c_void> {
    let cached = MAIN_HWND.load(std::sync::atomic::Ordering::SeqCst);
    if cached != 0 {
        return Some(cached as *mut std::ffi::c_void);
    }
    unsafe {
        EnumWindows(Some(find_cb), 0);
    }
    let found = MAIN_HWND.load(std::sync::atomic::Ordering::SeqCst);
    if found == 0 {
        None
    } else {
        Some(found as *mut std::ffi::c_void)
    }
}

pub fn hide_main_window() {
    if let Some(h) = main_hwnd() {
        unsafe { ShowWindow(h, SW_HIDE) };
    }
}

pub fn show_main_window() {
    if let Some(h) = main_hwnd() {
        unsafe {
            ShowWindow(h, SW_SHOW);
            if IsIconic(h) != 0 {
                ShowWindow(h, SW_RESTORE);
            }
            SetForegroundWindow(h);
        }
    }
}

// ---------- 单实例：再次双击只把已有窗口叫出来 ----------

static SHOW_EVENT: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

/// 已有实例在运行：唤醒它并返回 true（本进程应立刻退出）
pub fn already_running() -> bool {
    let name = wide(r"Local\bgtrim_show");
    unsafe {
        let h = CreateEventW(std::ptr::null(), 0, 0, name.as_ptr());
        if h.is_null() {
            return false;
        }
        if GetLastError() == ERROR_ALREADY_EXISTS {
            SetEvent(h);
            CloseHandle(h);
            return true;
        }
        SHOW_EVENT.store(h as isize, std::sync::atomic::Ordering::SeqCst);
    }
    false
}

/// 在后台等「第二个实例」发出的唤醒信号（也用于托盘显示窗口）
pub fn spawn_show_watcher(cb: std::sync::Arc<dyn Fn() + Send + Sync>) {
    let raw = SHOW_EVENT.load(std::sync::atomic::Ordering::SeqCst);
    if raw == 0 {
        return;
    }
    thread::Builder::new()
        .name("bgtrim-show".into())
        .spawn(move || {
            let h = raw as HANDLE;
            loop {
                unsafe { WaitForSingleObject(h, INFINITE) };
                cb();
            }
        })
        .ok();
}
