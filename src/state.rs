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

pub struct AppState {
    pub phase: Phase,
    pub kernel_version: Option<String>,
    pub update: Update,
    /// 「从服务器读取规则」的进度/结果
    pub rules_status: String,
}

static STATE: LazyLock<Mutex<AppState>> = LazyLock::new(|| {
    Mutex::new(AppState {
        phase: Phase::Idle,
        kernel_version: None,
        update: Update::Idle,
        rules_status: String::new(),
    })
});

/// 修改状态并异步刷新 UI（任何线程可调用）。
pub fn with<R>(f: impl FnOnce(&mut AppState) -> R) -> R {
    let r = f(&mut STATE.lock().unwrap());
    dispatch2::DispatchQueue::main().exec_async(crate::ui::refresh);
    r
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
