//! 分流模式的规则：以调试模式登录一次，读取服务器下发的资源（与独立模式路由同源），
//! 合并成 DOMAIN-SUFFIX / IP-CIDR 规则缓存到 rules.txt。
//! 同一账户同时只能有一个会话，所以已连接时会先断开、读完再自动重连。

use crate::kernel;
use crate::prefs::Account;
use crate::state;
use std::io::{BufRead, BufReader, Write};
use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime};

static FETCHING: AtomicBool = AtomicBool::new(false);

fn path() -> PathBuf {
    kernel::support_dir().join("rules.txt")
}

/// 缓存的规则：(读取时间, 规则行)
pub fn load() -> Option<(String, Vec<String>)> {
    let text = std::fs::read_to_string(path()).ok()?;
    let mut lines = text.lines();
    let when = lines.next()?.trim_start_matches("# ").to_string();
    let rules: Vec<String> = lines.filter(|l| !l.is_empty()).map(str::to_string).collect();
    (!rules.is_empty()).then_some((when, rules))
}

pub fn is_fetching() -> bool {
    FETCHING.load(Ordering::SeqCst)
}

fn status(msg: &str) {
    let msg = msg.to_string();
    state::with(|s| s.rules_status = msg);
}

pub fn fetch() {
    if FETCHING.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| {
        let was_running = kernel::is_running();
        if was_running {
            status("暂时断开 VPN…");
            kernel::stop_and_wait();
        }
        status("正在登录并读取规则（约 10 秒）…");
        let result = capture().and_then(|lines| {
            let rules = to_rules(&lines);
            if rules.is_empty() {
                return Err("服务器没有下发规则".into());
            }
            let head = format!("# {}", state::fmt_time(SystemTime::now(), true));
            std::fs::write(path(), format!("{head}\n{}\n", rules.join("\n")))
                .map(|_| rules.len())
                .map_err(|e| e.to_string())
        });
        // 先清标志再报结果：界面收到结果时按钮就该恢复可点
        FETCHING.store(false, Ordering::SeqCst);
        status(&match result {
            Ok(n) => format!("已读取 {n} 条规则"),
            Err(e) => format!("读取失败：{}", kernel::friendly(&e)),
        });
        if was_running {
            kernel::connect();
        }
    });
}

/// 启动一个临时内核（调试日志、随机端口），收集资源日志直到登录完成。
fn capture() -> Result<Vec<String>, String> {
    Account::load().validate()?;
    let mut child = Command::new(kernel::kernel_path())
        .arg("--config")
        .arg(Account::config_path())
        .args(["--debug-dump", "--socks-bind", "127.0.0.1:0", "--http-bind", "127.0.0.1:0"])
        .args(["--local-dns-server", &kernel::underlay_dns()])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    // 内核的普通日志（Add …、VPN client started）在 stdout，panic 在 stderr，两路都读。
    // 服务器下发的资源名可能不是 UTF-8，按字节读、宽松解码，避免读到乱码就中断。
    // 带时间戳的日志行同时写进 rules-capture.log 便于排查（不记流量十六进制转储）。
    let log = std::sync::Arc::new(std::sync::Mutex::new(
        std::fs::File::create(kernel::support_dir().join("rules-capture.log")).ok(),
    ));
    let (tx, rx) = mpsc::channel();
    let readers: [Box<dyn std::io::Read + Send>; 2] =
        [Box::new(child.stdout.take().unwrap()), Box::new(child.stderr.take().unwrap())];
    for out in readers {
        let (tx, log) = (tx.clone(), log.clone());
        std::thread::spawn(move || {
            let mut r = BufReader::new(out);
            let mut buf = Vec::new();
            while r.read_until(b'\n', &mut buf).map(|n| n > 0).unwrap_or(false) {
                let line = String::from_utf8_lossy(&buf).trim_end().to_string();
                buf.clear();
                if line.starts_with("20") {
                    if let Some(f) = log.lock().unwrap().as_mut() {
                        let _ = writeln!(f, "{line}");
                    }
                }
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
    }
    drop(tx);
    let deadline = Instant::now() + Duration::from_secs(40);
    let (mut lines, mut last_err, mut started) = (Vec::new(), String::new(), false);
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        match rx.recv_timeout(left) {
            Ok(l) if l.contains("VPN client started") => {
                started = true;
                break;
            }
            Ok(l) if l.contains("Add ") => lines.push(l),
            Ok(l) if l.to_ascii_lowercase().contains("error") || l.contains("panic") => last_err = l,
            Ok(_) => {}
            Err(_) => break, // 超时或进程已退出
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    if started || !lines.is_empty() {
        Ok(lines)
    } else if !last_err.is_empty() {
        Err(last_err)
    } else {
        Err("登录超时".into())
    }
}

/// 调试：命令行直接读一次规则（--fetch-rules）
#[cfg(debug_assertions)]
pub fn self_test() {
    match capture() {
        Ok(lines) => {
            let rules = to_rules(&lines);
            println!("ok: {} resource lines -> {} rules", lines.len(), rules.len());
            for r in rules.iter().take(5) {
                println!("  {r}");
            }
        }
        Err(e) => println!("err: {e}"),
    }
}

fn ip(s: &str) -> Option<u32> {
    s.trim().parse::<Ipv4Addr>().ok().map(u32::from)
}

/// 解析 "Add IP range: a ~ b, …" / "Add IP: x, …" / "Add domain: d, …" / "Add DNS rule: d -> ip"
fn to_rules(lines: &[String]) -> Vec<String> {
    let mut domains = Vec::new();
    let mut ranges: Vec<(u32, u32)> = Vec::new();
    for l in lines {
        let field = |tag: &str| l.split_once(tag).map(|(_, r)| r.split(',').next().unwrap_or("").trim().to_string());
        if let Some(r) = field("Add IP range: ") {
            if let Some((a, b)) = r.split_once('~') {
                if let (Some(a), Some(b)) = (ip(a), ip(b)) {
                    ranges.push((a.min(b), a.max(b)));
                }
            }
        } else if let Some(h) = field("Add IP: ") {
            if let Some(a) = ip(&h) {
                ranges.push((a, a));
            }
        } else if let Some(d) = field("Add domain: ") {
            domains.push(d.trim_start_matches("*.").trim_start_matches('.').to_lowercase());
        } else if let Some((_, r)) = l.split_once("Add DNS rule: ") {
            if let Some((d, a)) = r.split_once("->") {
                domains.push(d.trim().to_lowercase());
                if let Some(a) = ip(a) {
                    ranges.push((a, a));
                }
            }
        }
    }
    domains.sort();
    domains.dedup();
    domains.retain(|d| !d.is_empty());

    // 合并重叠/相邻区间，再拆成 CIDR
    ranges.sort();
    let mut merged: Vec<(u32, u32)> = Vec::new();
    for (a, b) in ranges {
        match merged.last_mut() {
            Some((_, end)) if a <= end.saturating_add(1) => *end = (*end).max(b),
            _ => merged.push((a, b)),
        }
    }
    let mut out: Vec<String> = domains.into_iter().map(|d| format!("DOMAIN-SUFFIX,{d}")).collect();
    for (mut a, b) in merged {
        while a <= b {
            let mut size = if a == 0 { 32 } else { a.trailing_zeros().min(32) };
            while size > 0 && (a as u64 + (1u64 << size) - 1) > b as u64 {
                size -= 1;
            }
            out.push(format!("IP-CIDR,{}/{},no-resolve", Ipv4Addr::from(a), 32 - size));
            let next = a as u64 + (1u64 << size);
            if next > u32::MAX as u64 {
                break;
            }
            a = next as u32;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_to_cidrs() {
        let lines: Vec<String> = [
            "x Add IP range: 10.20.30.1 ~ 10.20.30.9, Port range: 1 ~ 65535, [all]",
            "x Add IP range: 10.20.30.11 ~ 10.20.30.254, Port range: 1 ~ 65535, [all]",
            "x Add IP: 10.20.30.10, Port range: 1 ~ 65535, [all]",
            "x Add IP range: 10.20.31.1 ~ 10.20.31.254, Port range: 1 ~ 65535, [all]",
            "x Add domain: wiki.corp.example, Port range: 1 ~ 65535, [all]",
            "x Add DNS rule: hr.corp.example -> 172.16.5.9",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let r = to_rules(&lines);
        assert!(r.contains(&"DOMAIN-SUFFIX,wiki.corp.example".into()));
        assert!(r.contains(&"DOMAIN-SUFFIX,hr.corp.example".into()));
        assert!(r.contains(&"IP-CIDR,172.16.5.9/32,no-resolve".into()));
        // .1~.254 合并后拆成 /32 /31 /30 /29 /28 /27 /26 /25(部分)…，首尾正确即可
        assert!(r.contains(&"IP-CIDR,10.20.30.1/32,no-resolve".into()));
        assert!(r.contains(&"IP-CIDR,10.20.30.128/26,no-resolve".into()));
        assert!(r.contains(&"IP-CIDR,10.20.30.254/32,no-resolve".into()));
        assert!(!r.iter().any(|x| x.starts_with("IP-CIDR,10.20.30.0/")));
    }
}
