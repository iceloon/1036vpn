//! 更新 1036VPN 本身（内核随 app 一起发布）：
//! GitHub Releases → 下载 .dmg → SHA-256 校验 → 挂载并替换 app → 重启。

use crate::kernel;
use crate::prefs;
use crate::state::{self, Release, Update};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime};

const REPO: &str = "iceloon/1036vpn";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn project_page() -> String {
    format!("https://github.com/{REPO}")
}

/// 先直连；失败时若系统设置了代理，再经系统代理重试一次。
fn curl(args: &[&str], via_proxy: bool) -> Command {
    let mut c = Command::new("/usr/bin/curl");
    c.args(["-fsSL", "--connect-timeout", "15", "-A", "1036VPN"]);
    match (via_proxy, system_proxy()) {
        (true, Some(p)) => c.args(["-x", &p]),
        _ => c.args(["--noproxy", "*"]),
    };
    c.args(args);
    c
}

fn system_proxy() -> Option<String> {
    let out = Command::new("/usr/sbin/scutil").arg("--proxy").output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let get = |k: &str| {
        text.lines()
            .find_map(|l| l.trim().strip_prefix(k)?.trim().strip_prefix(':').map(|v| v.trim().to_string()))
    };
    for (scheme, kind) in [("http", "HTTPS"), ("http", "HTTP"), ("socks5h", "SOCKS")] {
        if get(&format!("{kind}Enable")).as_deref() == Some("1") {
            return Some(format!("{scheme}://{}:{}", get(&format!("{kind}Proxy"))?, get(&format!("{kind}Port"))?));
        }
    }
    None
}

fn run_curl(args: &[&str]) -> Result<Vec<u8>, String> {
    let mut last = String::new();
    for via_proxy in [false, true] {
        if via_proxy && system_proxy().is_none() {
            break;
        }
        match curl(args, via_proxy).output() {
            Ok(o) if o.status.success() => return Ok(o.stdout),
            Ok(o) => last = format!("curl {}", o.status),
            Err(e) => last = e.to_string(),
        }
    }
    Err(format!("无法访问 GitHub（{last}）"))
}

fn parse_ver(v: &str) -> Vec<u32> {
    v.trim_start_matches('v').split('.').map(|x| x.parse().unwrap_or(0)).collect()
}

fn fetch_latest() -> Result<Option<Release>, String> {
    let api = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let out = match run_curl(&["--max-time", "30", "-H", "Accept: application/vnd.github+json", &api]) {
        Ok(o) => o,
        // 仓库还没有任何发布时接口返回 404
        Err(e) if e.contains("22") => return Ok(None),
        Err(e) => return Err(e),
    };
    let v: serde_json::Value = serde_json::from_slice(&out).map_err(|e| e.to_string())?;
    let asset = v["assets"]
        .as_array()
        .and_then(|a| a.iter().find(|x| x["name"].as_str().is_some_and(|n| n.ends_with(".dmg"))))
        .ok_or("最新发布里没有 .dmg 安装包")?;
    Ok(Some(Release {
        version: v["tag_name"].as_str().unwrap_or("").to_string(),
        url: asset["browser_download_url"].as_str().unwrap_or("").to_string(),
        sha256: asset["digest"].as_str().unwrap_or("").trim_start_matches("sha256:").to_lowercase(),
        size: asset["size"].as_u64().unwrap_or(0),
        notes: v["body"].as_str().unwrap_or("").trim().to_string(),
        published: v["published_at"].as_str().unwrap_or("").chars().take(10).collect(),
    }))
}

pub fn check() {
    if matches!(state::read(|s| s.update.clone()), Update::Checking | Update::Working { .. }) {
        return;
    }
    state::with(|s| s.update = Update::Checking);
    std::thread::spawn(|| {
        let result = fetch_latest();
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs();
        prefs::set_i64(prefs::LAST_CHECK, now as i64);
        state::with(|s| {
            s.update = match result {
                Err(e) => Update::Failed(e),
                Ok(Some(r)) if parse_ver(&r.version) > parse_ver(VERSION) => Update::Available(r),
                Ok(_) => Update::UpToDate,
            }
        });
    });
}

/// 后台线程：每小时看一眼，距上次检查超过 24 小时就查一次。
pub fn start_auto_check() {
    std::thread::spawn(|| loop {
        if prefs::get_bool(prefs::AUTO_CHECK, true) {
            let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_secs() as i64;
            if now - prefs::get_i64(prefs::LAST_CHECK) > 24 * 3600 {
                check();
            }
        }
        std::thread::sleep(Duration::from_secs(3600));
    });
}

fn step(release: &Release, step: &str, progress: f64) {
    let (release, step) = (release.clone(), step.to_string());
    state::with(move |s| s.update = Update::Working { release, step, progress });
}

pub fn install(release: Release) {
    if matches!(state::read(|s| s.update.clone()), Update::Working { .. }) {
        return;
    }
    step(&release, "下载中…", 0.0);
    std::thread::spawn(move || {
        let tmp = kernel::support_dir().join("update");
        let result = do_install(&release, &tmp);
        if let Some(mnt) = mount_point(&tmp) {
            let _ = Command::new("/usr/bin/hdiutil").args(["detach", "-quiet", "-force"]).arg(mnt).status();
        }
        let _ = std::fs::remove_dir_all(&tmp);
        match result {
            Ok(app) => relaunch(&app),
            Err(e) => state::with(|s| s.update = Update::Failed(e)),
        }
    });
}

fn mount_point(tmp: &Path) -> Option<PathBuf> {
    let p = tmp.join("mnt");
    p.exists().then_some(p)
}

/// 当前运行的 .app 路径（…/1036VPN.app）
fn current_app() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    exe.ancestors()
        .find(|p| p.extension().is_some_and(|e| e == "app"))
        .map(Path::to_path_buf)
        .ok_or("当前不是从 .app 运行，无法自动更新".into())
}

fn do_install(r: &Release, tmp: &Path) -> Result<PathBuf, String> {
    if r.sha256.len() != 64 {
        return Err("该发布未提供 SHA-256，为安全起见已中止".into());
    }
    let app = current_app()?;
    let _ = std::fs::remove_dir_all(tmp);
    std::fs::create_dir_all(tmp).map_err(|e| e.to_string())?;
    let dmg = tmp.join("1036VPN.dmg");

    // 1. 下载（轮询文件大小显示进度；直连失败再试系统代理）
    let mut ok = false;
    for via_proxy in [false, true] {
        if via_proxy && system_proxy().is_none() {
            break;
        }
        let dmg_s = dmg.to_string_lossy().to_string();
        let mut child = curl(&["--max-time", "900", "-o", &dmg_s, &r.url], via_proxy)
            .stdin(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())?;
        let status = loop {
            if let Some(st) = child.try_wait().map_err(|e| e.to_string())? {
                break st;
            }
            let got = std::fs::metadata(&dmg).map(|m| m.len()).unwrap_or(0);
            if r.size > 0 {
                step(r, &format!("下载中… {:.1} / {:.1} MB", got as f64 / 1e6, r.size as f64 / 1e6), got as f64 / r.size as f64);
            }
            std::thread::sleep(Duration::from_millis(250));
        };
        if status.success() {
            ok = true;
            break;
        }
    }
    if !ok {
        return Err("下载失败，请检查网络或稍后重试".into());
    }

    // 2. 校验
    step(r, "校验 SHA-256…", 1.0);
    if sha256_file(&dmg)? != r.sha256 {
        return Err("SHA-256 不匹配，已丢弃下载文件".into());
    }

    // 3. 挂载并复制新 app
    step(r, "安装中…", 1.0);
    let mnt = tmp.join("mnt");
    let attached = Command::new("/usr/bin/hdiutil")
        .args(["attach", "-quiet", "-nobrowse", "-readonly", "-mountpoint"])
        .arg(&mnt)
        .arg(&dmg)
        .status();
    if !attached.map(|s| s.success()).unwrap_or(false) {
        return Err("无法打开安装包".into());
    }
    let src = std::fs::read_dir(&mnt)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e == "app"))
        .ok_or("安装包里没有 .app")?;
    let staged = app.with_extension("app.new");
    let _ = std::fs::remove_dir_all(&staged);
    let copied = Command::new("/usr/bin/ditto").arg(&src).arg(&staged).status();
    if !copied.map(|s| s.success()).unwrap_or(false) {
        let _ = std::fs::remove_dir_all(&staged);
        return Err(format!("没有写入 {} 的权限，请手动下载安装", app.parent().unwrap().display()));
    }

    // 4. 替换：旧 app 先挪走，新 app 就位；失败则还原
    kernel::stop_and_wait();
    let old = app.with_extension("app.old");
    let _ = std::fs::remove_dir_all(&old);
    std::fs::rename(&app, &old).map_err(|e| format!("替换失败：{e}"))?;
    if let Err(e) = std::fs::rename(&staged, &app) {
        let _ = std::fs::rename(&old, &app);
        return Err(format!("替换失败：{e}"));
    }
    let _ = std::fs::remove_dir_all(&old);
    Ok(app)
}

/// 新 app 已就位：延迟 1 秒再打开它，然后本进程退出。
fn relaunch(app: &Path) {
    let _ = Command::new("/bin/sh")
        .arg("-c")
        .arg("sleep 1; /usr/bin/open -n \"$0\"")
        .arg(app)
        .spawn();
    dispatch2::DispatchQueue::main().exec_async(crate::tray::terminate);
}

fn sha256_file(p: &Path) -> Result<String, String> {
    let mut f = std::fs::File::open(p).map_err(|e| e.to_string())?;
    let mut h = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}
