//! 全局状态：后台线程修改后，通过 GCD 主队列通知 UI 刷新。

use std::sync::{LazyLock, Mutex};
use std::time::SystemTime;

#[derive(Clone, PartialEq)]
pub enum Phase {
    Idle,
    Connecting(String),
    Connected(SystemTime),
    Error(String),
}

#[derive(Clone, Default)]
pub struct Release {
    pub version: String,
    pub url: String,
    pub sha256: String,
    pub size: u64,
    pub notes: String,
    pub published: String,
}

#[derive(Clone)]
pub enum Update {
    Idle,
    Checking,
    UpToDate,
    Available(Release),
    Working { release: Release, step: String, progress: f64 },
    Failed(String),
}

/// 界面进程要显示、但只有常驻进程知道的信息；随状态快照一起发过去
#[derive(Clone, Default)]
pub struct Ext {
    pub running: bool,
    pub running_standalone: bool,
    pub standalone: bool,
    pub fetching: bool,
    pub auto_check: bool,
    pub last_check: i64,
    pub mem_app: Option<u64>,
    pub mem_kernel: Option<u64>,
}

pub struct AppState {
    pub phase: Phase,
    pub kernel_version: Option<String>,
    pub update: Update,
    /// 「从服务器读取规则」的进度/结果
    pub rules_status: String,
    /// 只在界面进程里有意义
    pub ext: Ext,
}

static STATE: LazyLock<Mutex<AppState>> = LazyLock::new(|| {
    Mutex::new(AppState {
        phase: Phase::Idle,
        kernel_version: None,
        update: Update::Idle,
        rules_status: String::new(),
        ext: Ext::default(),
    })
});

/// 状态变化后在主线程调用的刷新函数：常驻进程刷新图标并通知界面进程，界面进程重画界面
static REFRESH: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();

pub fn set_refresh(f: fn()) {
    let _ = REFRESH.set(f);
}

/// 修改状态并异步刷新 UI（任何线程可调用）。
pub fn with<R>(f: impl FnOnce(&mut AppState) -> R) -> R {
    let r = f(&mut STATE.lock().unwrap());
    if let Some(f) = REFRESH.get() {
        dispatch2::DispatchQueue::main().exec_async(*f);
    }
    r
}

/// 只更新内存数字，不触发整页刷新（界面进程每秒收一次）。
pub fn set_mem(app: Option<u64>, kernel: Option<u64>) {
    let mut s = STATE.lock().unwrap();
    s.ext.mem_app = app;
    s.ext.mem_kernel = kernel;
}

/// 只读访问。
pub fn read<R>(f: impl FnOnce(&AppState) -> R) -> R {
    f(&STATE.lock().unwrap())
}

/// 本地时间格式化，pattern: 0 = HH:MM，1 = MM-DD HH:MM
pub fn fmt_time(t: SystemTime, with_date: bool) -> String {
    let secs = t
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0) as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&secs, &mut tm) };
    if with_date {
        format!("{:02}-{:02} {:02}:{:02}", tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min)
    } else {
        format!("{:02}:{:02}", tm.tm_hour, tm.tm_min)
    }
}
