//! zju-connect 内核：安装位置、版本、子进程启动/停止、日志解析。

use crate::prefs::Account;
use crate::state::{self, Phase};
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

pub const SOCKS: &str = "127.0.0.1:1080";
pub const HTTP: &str = "127.0.0.1:1081";

static PID: AtomicI32 = AtomicI32::new(0);
static STOPPING: AtomicBool = AtomicBool::new(false);
static LAST_ERROR: Mutex<String> = Mutex::new(String::new());

fn home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/tmp".into()))
}

pub fn support_dir() -> PathBuf {
    home().join("Library/Application Support/1036VPN")
}

pub fn kernel_dir() -> PathBuf {
    support_dir().join("kernel")
}

pub fn kernel_path() -> PathBuf {
    kernel_dir().join("zju-connect")
}

pub fn log_path() -> PathBuf {
    home().join("Library/Logs/1036VPN/zju-connect.log")
}

/// 退出 app 时清空日志（内核日志和读规则日志）。
pub fn clear_logs() {
    for p in [log_path(), support_dir().join("rules-capture.log")] {
        if p.exists() {
            let _ = std::fs::write(&p, "");
        }
    }
}

fn pid_file() -> PathBuf {
    support_dir().join("kernel.pid")
}

/// 内核随 app 发布：启动时若 app 包里的内核与已安装的不同（首次运行或 app 已更新），就复制过去。
pub fn ensure_installed() {
    let _ = std::fs::create_dir_all(kernel_dir());
    let _ = std::fs::create_dir_all(log_path().parent().unwrap());
    let bundled = std::env::current_exe()
        .ok()
        .and_then(|p| Some(p.parent()?.parent()?.join("Resources/zju-connect")));
    if let Some(src) = bundled.filter(|p| p.exists()) {
        if !same_file(&src, &kernel_path()) {
            let tmp = kernel_dir().join("zju-connect.new");
            if std::fs::copy(&src, &tmp).is_ok() {
                set_exec(&tmp);
                let _ = std::fs::rename(&tmp, kernel_path());
            }
        }
    }
}

pub fn set_exec(p: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755));
}

/// 运行 `--version`，返回 "v1.3.1" 形式；跑不起来返回 None。
pub fn version_of(p: &std::path::Path) -> Option<String> {
    let out = Command::new(p).arg("--version").stdin(Stdio::null()).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
    text.split_whitespace()
        .find(|w| w.starts_with('v') && w[1..].starts_with(|c: char| c.is_ascii_digit()))
        .map(str::to_string)
}

pub fn refresh_versions() {
    let cur = version_of(&kernel_path());
    state::with(|s| s.kernel_version = cur);
}

/// 上次 app 异常退出留下的内核进程，启动时清掉。
pub fn cleanup_stale() {
    let Ok(text) = std::fs::read_to_string(pid_file()) else { return };
    let Ok(pid) = text.trim().parse::<i32>() else { return };
    let comm = Command::new("/bin/ps").args(["-p", &pid.to_string(), "-o", "comm="]).output();
    if let Ok(o) = comm {
        let comm = String::from_utf8_lossy(&o.stdout);
        // 独立模式下记录的是 sudo 的 pid，SIGTERM 会被 sudo 转发给 root 内核
        if comm.contains("zju-connect") || comm.trim().ends_with("sudo") {
            unsafe { libc::kill(pid, libc::SIGTERM) };
        }
    }
    let _ = std::fs::remove_file(pid_file());
}

/// 进程的实际内存占用（phys_footprint，即「活动监视器」的「内存」列），读不到返回 None
pub fn footprint(pid: i32) -> Option<u64> {
    extern "C" {
        fn proc_pid_rusage(pid: libc::c_int, flavor: libc::c_int, buffer: *mut libc::rusage_info_v2) -> libc::c_int;
    }
    let mut info: libc::rusage_info_v2 = unsafe { std::mem::zeroed() };
    let r = unsafe { proc_pid_rusage(pid, libc::RUSAGE_INFO_V2, &mut info) };
    (r == 0).then_some(info.ri_phys_footprint)
}

/// 内核的内存占用；独立模式下内核以 root 运行，普通权限读不到
pub fn memory() -> Option<u64> {
    let pid = PID.load(Ordering::SeqCst);
    if pid == 0 || running_standalone() {
        return None;
    }
    footprint(pid)
}

pub fn is_running() -> bool {
    PID.load(Ordering::SeqCst) != 0
}

/// 独立模式用的 root 内核副本（root 拥有，普通进程改不了，才能安全地免密 sudo）。
pub const ROOT_KERNEL: &str = "/usr/local/libexec/1036vpn/zju-connect";
const SUDOERS: &str = "/etc/sudoers.d/1036vpn";
static STARTING: AtomicBool = AtomicBool::new(false);
/// 已连接后被服务器断开（会话过期等）时自动重新登录的次数，连上后清零。
static RECONNECTS: AtomicU32 = AtomicU32::new(0);
const MAX_RECONNECTS: u32 = 3;
static RUNNING_STANDALONE: AtomicBool = AtomicBool::new(false);

/// 当前这次连接是否为独立模式（设置改了也只在下次连接生效）。
pub fn running_standalone() -> bool {
    RUNNING_STANDALONE.load(Ordering::SeqCst)
}

pub fn standalone() -> bool {
    crate::prefs::get_bool(crate::prefs::STANDALONE, true)
}

pub fn connect() {
    if is_running() || STARTING.swap(true, Ordering::SeqCst) {
        return;
    }
    STOPPING.store(false, Ordering::SeqCst);
    state::with(|s| s.phase = Phase::Connecting("正在启动内核…".into()));
    std::thread::spawn(|| {
        if let Err(e) = start() {
            RECONNECTS.store(0, Ordering::SeqCst);
            state::with(|s| s.phase = Phase::Error(e));
        }
        STARTING.store(false, Ordering::SeqCst);
    });
}

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn same_file(a: &std::path::Path, b: &std::path::Path) -> bool {
    use std::io::Read;
    let (Ok(mut fa), Ok(mut fb)) = (std::fs::File::open(a), std::fs::File::open(b)) else { return false };
    if fa.metadata().map(|m| m.len()).ok() != fb.metadata().map(|m| m.len()).ok() {
        return false;
    }
    let (mut ba, mut bb) = (vec![0u8; 1 << 16], vec![0u8; 1 << 16]);
    loop {
        let (na, nb) = (fa.read(&mut ba).unwrap_or(0), fb.read(&mut bb).unwrap_or(0));
        if na != nb || ba[..na] != bb[..nb] {
            return false;
        }
        if na == 0 {
            return true;
        }
    }
}

/// 首次使用或内核更新后：弹一次系统管理员授权，把内核复制成 root 所有，并写 sudoers 免密规则。
fn ensure_root_kernel() -> Result<(), String> {
    let sudo_ok = Command::new("/usr/bin/sudo")
        .args(["-n", "-l", ROOT_KERNEL])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if sudo_ok && same_file(&kernel_path(), std::path::Path::new(ROOT_KERNEL)) {
        return Ok(());
    }
    state::with(|s| s.phase = Phase::Connecting("等待管理员授权…".into()));
    let user = std::env::var("USER").map_err(|_| "无法获取用户名".to_string())?;
    let rule = format!("{user} ALL=(root) NOPASSWD: {ROOT_KERNEL}");
    let script = format!(
        "set -e; mkdir -p /usr/local/libexec/1036vpn; cp {src} {dst}.new; chown root:wheel {dst}.new; \
         chmod 755 {dst}.new; mv -f {dst}.new {dst}; printf '%s\\n' {rule} > {sud}.tmp; chmod 440 {sud}.tmp; \
         /usr/sbin/visudo -cf {sud}.tmp >/dev/null; mv -f {sud}.tmp {sud}",
        src = sh_quote(&kernel_path().to_string_lossy()),
        dst = ROOT_KERNEL,
        rule = sh_quote(&rule),
        sud = SUDOERS,
    );
    let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
    let apple = format!(
        "do shell script \"{}\" with prompt \"{}\" with administrator privileges",
        esc(&script),
        esc("1036VPN 独立模式需要管理员权限：安装内核到 /usr/local/libexec/1036vpn，并允许免密启动（仅首次和内核更新后）。")
    );
    let out = Command::new("/usr/bin/osascript").args(["-e", &apple]).output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else if String::from_utf8_lossy(&out.stderr).contains("-128") {
        Err("已取消管理员授权。也可在 设置 › 连接方式 改用分流模式".into())
    } else {
        Err(format!("授权失败：{}", String::from_utf8_lossy(&out.stderr).trim()))
    }
}

/// 物理网卡（DHCP 下发）的 IPv4 DNS，取不到用 223.5.5.5。
pub fn underlay_dns() -> String {
    for ifname in ["en0", "en1"] {
        if let Ok(o) = Command::new("/usr/sbin/ipconfig").args(["getoption", ifname, "domain_name_server"]).output() {
            let v = String::from_utf8_lossy(&o.stdout).trim().to_string();
            if v.parse::<std::net::Ipv4Addr>().is_ok() {
                return v;
            }
        }
    }
    "223.5.5.5".into()
}

fn start() -> Result<(), String> {
    let acc = Account::load();
    acc.validate()?;
    if !kernel_path().exists() {
        return Err("内核未安装，请重新安装 1036VPN".into());
    }
    if TcpListener::bind(SOCKS).is_err() {
        return Err(format!("{SOCKS} 已被占用：可能 Docker EasyConnect 或另一个 zju-connect 正在运行"));
    }
    let standalone = standalone();
    let mut cmd = if standalone {
        ensure_root_kernel()?;
        let mut c = Command::new("/usr/bin/sudo");
        c.args(["-n", ROOT_KERNEL]);
        c
    } else {
        Command::new(kernel_path())
    };
    // 账户和密码都在 600 权限的 config.toml 里，不出现在 ps 参数中
    cmd.arg("--config").arg(Account::config_path());
    // 解析 VPN 服务器本身用物理网卡的 DNS：独立模式开 dns-hijack 后系统 DNS 指向隧道，
    // 再用系统 DNS 解析服务器会自我循环超时；SFM 等 TUN 的 DNS 也走不通物理网卡。
    cmd.args(["--local-dns-server", &underlay_dns()]);
    if standalone {
        cmd.args(["--tun-mode", "--add-route", "--dns-hijack"]);
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());

    if STOPPING.load(Ordering::SeqCst) {
        return Ok(()); // 等待授权期间用户已取消
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return Err(format!("内核启动失败：{e}")),
    };
    let pid = child.id() as i32;
    PID.store(pid, Ordering::SeqCst);
    RUNNING_STANDALONE.store(standalone, Ordering::SeqCst);
    LAST_ERROR.lock().unwrap().clear();
    let _ = std::fs::write(pid_file(), pid.to_string());
    state::with(|s| s.phase = Phase::Connecting("正在连接服务器…".into()));

    let log = std::sync::Arc::new(Mutex::new(open_log_for_append()));
    for pipe in [
        child.stdout.take().map(|p| Box::new(p) as Box<dyn std::io::Read + Send>),
        child.stderr.take().map(|p| Box::new(p) as Box<dyn std::io::Read + Send>),
    ]
    .into_iter()
    .flatten()
    {
        let log = log.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(pipe).lines().map_while(Result::ok) {
                if let Some(f) = log.lock().unwrap().as_mut() {
                    let _ = writeln!(f, "{line}");
                }
                handle_line(&line);
            }
        });
    }

    std::thread::spawn(move || {
        let status = child.wait();
        PID.store(0, Ordering::SeqCst);
        let _ = std::fs::remove_file(pid_file());
        let was_connected = state::read(|s| matches!(s.phase, Phase::Connected(_)));
        let reconnecting = RECONNECTS.load(Ordering::SeqCst) > 0;
        if !STOPPING.load(Ordering::SeqCst) && (was_connected || reconnecting) {
            let n = RECONNECTS.fetch_add(1, Ordering::SeqCst) + 1;
            if n <= MAX_RECONNECTS {
                schedule_reconnect(n);
                return;
            }
        }
        RECONNECTS.store(0, Ordering::SeqCst);
        let phase = if STOPPING.load(Ordering::SeqCst) {
            Phase::Idle
        } else {
            let last = LAST_ERROR.lock().unwrap().clone();
            Phase::Error(if !last.is_empty() {
                friendly(&last)
            } else if was_connected {
                "连接已断开（内核退出）".into()
            } else {
                format!("内核退出：{}", status.map(|s| s.to_string()).unwrap_or_default())
            })
        };
        state::with(|s| s.phase = phase);
    });
    Ok(())
}

/// 退避后重新登录；等待期间用户关掉开关（STOPPING）则放弃。
fn schedule_reconnect(n: u32) {
    let msg = format!("连接被服务器断开，正在重新连接（{n}/{MAX_RECONNECTS}）…");
    state::with(|s| s.phase = Phase::Connecting(msg));
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(3 * n as u64));
        if !STOPPING.load(Ordering::SeqCst) {
            connect();
        }
    });
}

/// 追加写日志（重连时保留之前的现场）；超过 5 MB 则清空重来。
fn open_log_for_append() -> Option<std::fs::File> {
    let path = log_path();
    let too_big = std::fs::metadata(&path).map(|m| m.len() > 5 * 1024 * 1024).unwrap_or(false);
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(!too_big)
        .write(true)
        .truncate(too_big)
        .open(&path)
        .ok()?;
    let _ = writeln!(f, "\n===== {} 连接 =====", state::fmt_time(SystemTime::now(), true));
    Some(f)
}

fn strip_ts(line: &str) -> &str {
    // Go log 前缀 "2026/12/19 10:00:00 "
    let b = line.as_bytes();
    if b.len() > 20 && b[4] == b'/' && b[13] == b':' {
        &line[20..]
    } else {
        line
    }
}

fn handle_line(line: &str) {
    let msg = strip_ts(line);
    let lower = msg.to_ascii_lowercase();
    if lower.contains("error") || lower.contains("fail") || lower.contains("required") {
        *LAST_ERROR.lock().unwrap() = msg.to_string();
    }
    let step = if msg.starts_with("Start ZJU Connect") {
        Some("正在连接服务器…")
    } else if msg.starts_with("VPN protocol") {
        Some("正在登录…")
    } else if msg.starts_with("VPN client started") {
        std::thread::spawn(wait_proxy_ready);
        Some("登录成功，正在启动代理…")
    } else {
        None
    };
    if let Some(step) = step {
        state::with(|s| {
            if matches!(s.phase, Phase::Connecting(_)) {
                s.phase = Phase::Connecting(step.into());
            }
        });
    }
}

/// SOCKS 端口能连上即视为已连接。
fn wait_proxy_ready() {
    let addr: SocketAddr = SOCKS.parse().unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline && is_running() {
        if TcpStream::connect_timeout(&addr, Duration::from_millis(300)).is_ok() {
            state::with(|s| {
                if matches!(s.phase, Phase::Connecting(_)) {
                    s.phase = Phase::Connected(SystemTime::now());
                }
            });
            RECONNECTS.store(0, Ordering::SeqCst);
            return;
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}

pub fn friendly(raw: &str) -> String {
    let l = raw.to_ascii_lowercase();
    if l.ends_with("eof") || l.contains("receiving") {
        format!("连接被服务器断开（会话可能已过期），自动重连 {MAX_RECONNECTS} 次未成功，请手动重连")
    } else if l.contains("decode certificate") {
        "证书无法解析：证书密码错误，或证书含 CA 链。到 设置 › 账户 重新选择一次证书即可自动处理".into()
    } else if l.contains("read certificate") {
        "读取证书文件失败，请检查证书路径".into()
    } else if l.contains("cert") {
        format!("证书验证失败：{raw}")
    } else if l.contains("password") || l.contains("username") || l.contains("login") {
        format!("登录失败（用户名或密码？）：{raw}")
    } else {
        raw.to_string()
    }
}

/// 发 SIGTERM，5 秒后仍未退出则 SIGKILL。
pub fn disconnect() {
    STOPPING.store(true, Ordering::SeqCst);
    let pid = PID.load(Ordering::SeqCst);
    if pid == 0 {
        // 没有进程：可能正在等待重连或管理员授权，直接取消
        RECONNECTS.store(0, Ordering::SeqCst);
        state::with(|s| {
            if matches!(s.phase, Phase::Connecting(_)) {
                s.phase = Phase::Idle;
            }
        });
        return;
    }
    unsafe { libc::kill(pid, libc::SIGTERM) };
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(5));
        if PID.load(Ordering::SeqCst) == pid {
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
    });
}

/// 同步停止（更新内核、退出 app 时用）。
pub fn stop_and_wait() {
    disconnect();
    let deadline = Instant::now() + Duration::from_secs(6);
    while is_running() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
}

pub fn open_log() {
    let _ = Command::new("/usr/bin/open").args(["-a", "Console"]).arg(log_path()).spawn();
}

/// 调试：用假内核验证断线自动重连（仅 debug 构建，HOME 指向临时目录时用）。
#[cfg(debug_assertions)]
pub fn self_test_reconnect() {
    crate::prefs::set_bool(crate::prefs::STANDALONE, false);
    connect();
    let mut last = String::new();
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(45) {
        let now = state::read(|s| match &s.phase {
            Phase::Idle => "Idle".to_string(),
            Phase::Connecting(m) => format!("Connecting: {m}"),
            Phase::Connected(_) => "Connected".to_string(),
            Phase::Error(e) => format!("Error: {e}"),
        });
        if now != last {
            eprintln!("{:>5.1}s  {now}", t0.elapsed().as_secs_f32());
            last = now;
        }
        if last.starts_with("Error") {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}
