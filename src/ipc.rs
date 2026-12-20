//! 常驻进程 ⇄ 界面进程：每行一条消息。
//! 常驻 → 界面（stdin）：JSON，`{"t":"state",…}` / `{"t":"mem",…}` / `{"t":"popover","anchor":[x,y,w,h]}`
//! 界面 → 常驻（stdout）：纯文本动作，如 `connect`、`mode 1`

use crate::state::{self, Ext, Phase, Release, Update};
use serde_json::{json, Value};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn secs(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn release(r: &Release) -> Value {
    json!({ "version": r.version, "url": r.url, "sha256": r.sha256, "size": r.size, "notes": r.notes, "published": r.published })
}

fn text(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").to_string()
}

fn parse_release(v: &Value) -> Release {
    Release {
        version: text(v, "version"),
        url: text(v, "url"),
        sha256: text(v, "sha256"),
        size: v["size"].as_u64().unwrap_or(0),
        notes: text(v, "notes"),
        published: text(v, "published"),
    }
}

/// 常驻进程：把当前状态编码成一行
pub fn snapshot() -> String {
    use crate::{kernel, prefs, rules};
    let (phase, kernel_version, update, rules_status) =
        state::read(|s| (s.phase.clone(), s.kernel_version.clone(), s.update.clone(), s.rules_status.clone()));
    let phase = match &phase {
        Phase::Idle => json!({ "k": "idle" }),
        Phase::Connecting(step) => json!({ "k": "connecting", "text": step }),
        Phase::Connected(t) => json!({ "k": "connected", "since": secs(*t) }),
        Phase::Error(e) => json!({ "k": "error", "text": e }),
    };
    let update = match &update {
        Update::Idle => json!({ "k": "idle" }),
        Update::Checking => json!({ "k": "checking" }),
        Update::UpToDate => json!({ "k": "uptodate" }),
        Update::Available(r) => json!({ "k": "available", "release": release(r) }),
        Update::Working { release: r, step, progress } => {
            json!({ "k": "working", "release": release(r), "text": step, "progress": progress })
        }
        Update::Failed(e) => json!({ "k": "failed", "text": e }),
    };
    json!({
        "t": "state",
        "phase": phase,
        "kernel_version": kernel_version,
        "update": update,
        "rules_status": rules_status,
        "running": kernel::is_running(),
        "running_standalone": kernel::running_standalone(),
        "standalone": kernel::standalone(),
        "fetching": rules::is_fetching(),
        "auto_check": prefs::get_bool(prefs::AUTO_CHECK, true),
        "last_check": prefs::get_i64(prefs::LAST_CHECK),
        "mem_app": kernel::footprint(std::process::id() as i32),
        "mem_kernel": kernel::memory(),
    })
    .to_string()
}

/// 常驻进程：只含内存数字的一行（弹窗开着时每秒一次）
pub fn mem() -> String {
    use crate::kernel;
    json!({ "t": "mem", "app": kernel::footprint(std::process::id() as i32), "kernel": kernel::memory() }).to_string()
}

/// 界面进程：把收到的快照写进本地状态（随后自动重画）
pub fn apply(v: &Value) {
    let p = &v["phase"];
    let phase = match p["k"].as_str() {
        Some("connecting") => Phase::Connecting(text(p, "text")),
        Some("connected") => Phase::Connected(UNIX_EPOCH + Duration::from_secs(p["since"].as_u64().unwrap_or(0))),
        Some("error") => Phase::Error(text(p, "text")),
        _ => Phase::Idle,
    };
    let u = &v["update"];
    let update = match u["k"].as_str() {
        Some("checking") => Update::Checking,
        Some("uptodate") => Update::UpToDate,
        Some("available") => Update::Available(parse_release(&u["release"])),
        Some("working") => Update::Working {
            release: parse_release(&u["release"]),
            step: text(u, "text"),
            progress: u["progress"].as_f64().unwrap_or(0.0),
        },
        Some("failed") => Update::Failed(text(u, "text")),
        _ => Update::Idle,
    };
    let flag = |k: &str| v[k].as_bool().unwrap_or(false);
    let ext = Ext {
        running: flag("running"),
        running_standalone: flag("running_standalone"),
        standalone: flag("standalone"),
        fetching: flag("fetching"),
        auto_check: flag("auto_check"),
        last_check: v["last_check"].as_i64().unwrap_or(0),
        mem_app: v["mem_app"].as_u64(),
        mem_kernel: v["mem_kernel"].as_u64(),
    };
    state::with(|s| {
        s.phase = phase;
        s.kernel_version = v["kernel_version"].as_str().map(str::to_string);
        s.update = update;
        s.rules_status = text(v, "rules_status");
        s.ext = ext;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_round_trip() {
        state::with(|s| {
            s.phase = Phase::Connected(UNIX_EPOCH + Duration::from_secs(1_800_000_000));
            s.update = Update::Available(Release { version: "v9.9.9".into(), size: 42, ..Default::default() });
            s.rules_status = "已读取 3 条规则".into();
        });
        let line = snapshot();
        state::with(|s| {
            s.phase = Phase::Idle;
            s.update = Update::Idle;
            s.rules_status.clear();
        });
        apply(&serde_json::from_str(&line).unwrap());
        state::read(|s| {
            assert!(s.phase == Phase::Connected(UNIX_EPOCH + Duration::from_secs(1_800_000_000)));
            assert!(matches!(&s.update, Update::Available(r) if r.version == "v9.9.9" && r.size == 42));
            assert_eq!(s.rules_status, "已读取 3 条规则");
            assert!(s.ext.mem_app.is_some());
        });
    }
}
