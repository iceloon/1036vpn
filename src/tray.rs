//! 常驻进程的界面部分：只有菜单栏图标。
//! 弹窗和设置窗口在按需启动的界面进程里（同一个可执行文件加 `--ui`），关掉即退出，
//! 界面框架占用的内存随之全部归还。

use crate::state::{self, Phase, Update};
use crate::{ipc, kernel, prefs, rules, updater, Target};
use objc2::rc::Retained;
use objc2::{sel, MainThreadMarker};
use objc2_app_kit::*;
use objc2_foundation::NSString;
use std::cell::RefCell;
use std::io::{BufRead, BufReader, Write};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

struct Tray {
    mtm: MainThreadMarker,
    item: Retained<NSStatusItem>,
    /// 图标只在状态变化时重设
    shown: RefCell<&'static str>,
}

struct Helper {
    pid: u32,
    stdin: ChildStdin,
}

thread_local! {
    static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) };
}

static HELPER: Mutex<Option<Helper>> = Mutex::new(None);
/// 界面进程上次退出的时间：点图标关弹窗时，弹窗会先自己关掉并退出，紧跟着的这次点击不应再打开它
static LAST_EXIT: Mutex<Option<Instant>> = Mutex::new(None);

pub fn setup(mtm: MainThreadMarker, target: Retained<Target>) {
    let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
    if let Some(b) = item.button(mtm) {
        unsafe {
            b.setTarget(Some(&target));
            b.setAction(Some(sel!(togglePopover:)));
        }
    }
    // target 要活到进程结束：按钮只弱引用它
    std::mem::forget(target);
    TRAY.with(|t| *t.borrow_mut() = Some(Tray { mtm, item, shown: RefCell::new("") }));
    state::set_refresh(refresh);
    refresh();
}

/// 状态变化后：更新菜单栏图标，并把最新状态发给界面进程（如果开着）
pub fn refresh() {
    let phase = state::read(|s| s.phase.clone());
    TRAY.with(|t| {
        let t = t.borrow();
        let Some(t) = t.as_ref() else { return };
        let sym = match &phase {
            Phase::Idle => "shield.slash",
            Phase::Connecting(_) => "shield.lefthalf.filled",
            Phase::Connected(_) => "checkmark.shield",
            Phase::Error(_) => "exclamationmark.shield",
        };
        if *t.shown.borrow() == sym {
            return;
        }
        *t.shown.borrow_mut() = sym;
        if let Some(b) = t.item.button(t.mtm) {
            let name = NSString::from_str(sym);
            if let Some(img) = NSImage::imageWithSystemSymbolName_accessibilityDescription(&name, None) {
                img.setTemplate(true);
                b.setImage(Some(&img));
            }
            b.setContentTintColor(matches!(phase, Phase::Error(_)).then(NSColor::systemRedColor).as_deref());
        }
    });
    push_state();
}

fn push_state() {
    if HELPER.lock().unwrap().is_some() {
        send(&ipc::snapshot());
    }
}

/// 给界面进程发一行；它已经退出则返回 false
fn send(line: &str) -> bool {
    let mut h = HELPER.lock().unwrap();
    let Some(helper) = h.as_mut() else { return false };
    writeln!(helper.stdin, "{line}").and_then(|_| helper.stdin.flush()).is_ok()
}

/// 启动界面进程（已在运行则什么也不做）
fn ensure_helper() -> bool {
    if HELPER.lock().unwrap().is_some() {
        return true;
    }
    let Ok(exe) = std::env::current_exe() else { return false };
    let spawned = Command::new(exe).arg("--ui").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn();
    let Ok(mut child) = spawned else { return false };
    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else { return false };
    let pid = child.id();
    *HELPER.lock().unwrap() = Some(Helper { pid, stdin });
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            dispatch2::DispatchQueue::main().exec_async(move || handle(&line));
        }
        let _ = child.wait();
        let mut h = HELPER.lock().unwrap();
        if h.as_ref().is_some_and(|x| x.pid == pid) {
            *h = None;
        }
        *LAST_EXIT.lock().unwrap() = Some(Instant::now());
    });
    send(&ipc::snapshot())
}

/// 点了菜单栏图标：让界面进程在图标下方开/关弹窗
pub fn clicked() {
    let running = HELPER.lock().unwrap().is_some();
    let just_closed = LAST_EXIT.lock().unwrap().is_some_and(|t| t.elapsed() < Duration::from_millis(300));
    if !running && just_closed {
        return;
    }
    let anchor = TRAY.with(|t| {
        let t = t.borrow();
        let t = t.as_ref()?;
        Some(t.item.button(t.mtm)?.window()?.frame())
    });
    let Some(a) = anchor else { return };
    if ensure_helper() {
        send(&format!(
            r#"{{"t":"popover","anchor":[{},{},{},{}]}}"#,
            a.origin.x, a.origin.y, a.size.width, a.size.height
        ));
    }
}

/// 界面进程发来的动作（主线程）
fn handle(line: &str) {
    let (name, arg) = line.split_once(' ').unwrap_or((line, ""));
    match name {
        "connect" => match state::read(|s| s.phase.clone()) {
            Phase::Idle | Phase::Error(_) => kernel::connect(),
            _ => kernel::disconnect(),
        },
        "fetch_rules" => {
            rules::fetch();
            push_state();
        }
        "check_update" => updater::check(),
        "install_update" => {
            if let Update::Available(r) = state::read(|s| s.update.clone()) {
                updater::install(r);
            }
        }
        "mode" => {
            prefs::set_bool(prefs::STANDALONE, arg == "1");
            push_state();
        }
        "auto_check" => {
            prefs::set_bool(prefs::AUTO_CHECK, arg == "1");
            push_state();
        }
        "copied" => state::with(|s| s.rules_status = "已复制到剪贴板".into()),
        // 弹窗开着时每秒来要一次最新的内存数字
        "mem" => {
            send(&ipc::mem());
        }
        "quit" => quit(),
        #[cfg(debug_assertions)]
        "shown" => debug::shown(),
        _ => {}
    }
}

pub fn quit() {
    // 停内核最多要几秒，放到后台线程，别卡住菜单栏
    std::thread::spawn(|| {
        kernel::stop_and_wait();
        kernel::clear_logs();
        dispatch2::DispatchQueue::main().exec_async(terminate);
    });
}

pub fn terminate() {
    TRAY.with(|t| {
        if let Some(t) = t.borrow().as_ref() {
            NSApplication::sharedApplication(t.mtm).terminate(None);
        }
    });
}

/// 调试：模拟点图标、开设置，打印每一步常驻进程和界面进程的内存，以及弹窗出现的延迟
#[cfg(debug_assertions)]
pub mod debug {
    use super::*;

    static CLICKED_AT: Mutex<Option<Instant>> = Mutex::new(None);

    pub fn shown() {
        if let Some(t) = CLICKED_AT.lock().unwrap().take() {
            eprintln!("LATENCY click → popover shown: {} ms", t.elapsed().as_millis());
        }
    }

    fn mb(pid: u32) -> String {
        kernel::footprint(pid as i32).map(|b| format!("{:.1} MB", b as f64 / 1048576.0)).unwrap_or("-".into())
    }

    fn report(tag: &str) {
        let helper = HELPER.lock().unwrap().as_ref().map(|h| h.pid);
        eprintln!(
            "FP {tag}: resident {} | ui process {}",
            mb(std::process::id()),
            helper.map(mb).unwrap_or("not running".into())
        );
    }

    pub fn exercise() {
        std::thread::spawn(|| {
            let wait = |s| std::thread::sleep(Duration::from_secs(s));
            let main = |f: fn()| dispatch2::DispatchQueue::main().exec_async(f);
            let click = || {
                *CLICKED_AT.lock().unwrap() = Some(Instant::now());
                dispatch2::DispatchQueue::main().exec_async(clicked);
            };
            wait(3);
            report("cold");
            for round in 1..=2 {
                click();
                wait(4);
                report(&format!("{round} popover open"));
                if round == 1 {
                    // 界面进程 → 常驻进程 → 界面进程 走一个来回：让界面进程「点连接」，再看两边的状态
                    main(|| {
                        send(r#"{"t":"debug","do":"connect"}"#);
                    });
                    wait(2);
                    let phase = state::read(|s| match &s.phase {
                        Phase::Idle => "Idle".to_string(),
                        Phase::Connecting(m) => format!("Connecting: {m}"),
                        Phase::Connected(_) => "Connected".to_string(),
                        Phase::Error(e) => format!("Error: {e}"),
                    });
                    eprintln!("RESIDENT phase after ui-process connect: [{phase}]");
                    main(|| {
                        send(r#"{"t":"debug","do":"dump"}"#);
                    });
                    wait(1);
                }
                click();
                wait(3);
                report(&format!("{round} popover closed"));
                main(|| {
                    if ensure_helper() {
                        send(r#"{"t":"settings","section":0}"#);
                    }
                });
                wait(4);
                report(&format!("{round} settings open"));
                main(|| {
                    send(r#"{"t":"close"}"#);
                });
                wait(3);
                report(&format!("{round} settings closed"));
            }
            wait(15);
            report("idle 15s later");
            main(terminate);
        });
    }
}
