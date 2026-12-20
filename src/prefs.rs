//! 设置：偏好项存 NSUserDefaults；账户和密码存 600 权限的 config.toml（不用钥匙串）。

use objc2_foundation::{NSString, NSUserDefaults};
use std::path::{Path, PathBuf};

pub const AUTO_CHECK: &str = "autoCheckUpdate";
pub const LAST_CHECK: &str = "lastUpdateCheck";
pub const STANDALONE: &str = "standaloneMode";

fn defaults() -> objc2::rc::Retained<NSUserDefaults> {
    NSUserDefaults::standardUserDefaults()
}

pub fn get_bool(key: &str, default: bool) -> bool {
    let d = defaults();
    let k = NSString::from_str(key);
    if d.objectForKey(&k).is_none() {
        default
    } else {
        d.boolForKey(&k)
    }
}

pub fn set_bool(key: &str, value: bool) {
    defaults().setBool_forKey(value, &NSString::from_str(key));
}

pub fn get_i64(key: &str) -> i64 {
    defaults().integerForKey(&NSString::from_str(key)) as i64
}

pub fn set_i64(key: &str, value: i64) {
    defaults().setInteger_forKey(value as isize, &NSString::from_str(key));
}

#[derive(Clone, Default, PartialEq)]
pub struct Account {
    pub server: String,
    pub port: u16,
    pub username: String,
    pub password: String,
    pub cert_file: String,
    pub cert_password: String,
}

/// TOML 基本字符串转义
fn q(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// 解析 `"..."`（支持 \" \\ 转义）或裸值（去掉行尾注释）
fn unquote(v: &str) -> String {
    let Some(rest) = v.strip_prefix('"') else {
        return v.split('#').next().unwrap_or("").trim().to_string();
    };
    let mut out = String::new();
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => break,
            '\\' => out.extend(chars.next()),
            c => out.push(c),
        }
    }
    out
}

impl Account {
    /// 账户 + 密码统一存这一个文件（权限 600），zju-connect 直接 --config 读取，不用钥匙串。
    pub fn config_path() -> PathBuf {
        crate::kernel::support_dir().join("config.toml")
    }

    pub fn server() -> String {
        Self::load().server
    }

    pub fn load() -> Self {
        let default = Account { port: 443, ..Default::default() };
        Self::parse(&Self::config_path(), default.clone()).unwrap_or(default)
    }

    pub fn save(&self) -> Result<(), String> {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut t = String::from("# 由「1036VPN」生成，含密码，权限 600，请勿外传\n");
        t += "protocol = \"easyconnect\"\ndisable_zju_config = true\n";
        t += &format!("server_address = {}\nserver_port = {}\nusername = {}\npassword = {}\n",
            q(self.server.trim()), self.port, q(self.username.trim()), q(&self.password));
        if !self.cert_file.is_empty() {
            t += &format!("cert_file = {}\n", q(&self.cert_file));
        }
        if !self.cert_password.is_empty() {
            t += &format!("cert_password = {}\n", q(&self.cert_password));
        }
        t += &format!("socks_bind = {}\nhttp_bind = {}\n", q(crate::kernel::SOCKS), q(crate::kernel::HTTP));
        let path = Self::config_path();
        let _ = std::fs::create_dir_all(path.parent().unwrap());
        let mut f = std::fs::OpenOptions::new()
            .write(true).create(true).truncate(true).mode(0o600)
            .open(&path).map_err(|e| e.to_string())?;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        f.write_all(t.as_bytes()).map_err(|e| e.to_string())
    }

    /// 单位下发的 .p12 常带 CA 证书链，zju-connect 只认「本人证书 + 私钥」两项。
    /// 检测到 CA 链时，用系统自带的 LibreSSL 提取本人证书和私钥，另存为 client.p12（权限 600，
    /// 沿用原证书密码；LibreSSL 默认的旧式加密正好是 zju-connect 能解的），并改用新文件。
    /// 私钥只在两个 openssl 进程之间经内存管道传递，不落盘。返回是否做了转换。
    pub fn strip_ca_chain(&mut self) -> Result<bool, String> {
        use std::io::Write;
        use std::os::unix::fs::PermissionsExt;
        use std::process::{Command, Stdio};
        let out = crate::kernel::support_dir().join("client.p12");
        if self.cert_file.is_empty() || Path::new(&self.cert_file) == out {
            return Ok(false);
        }
        let ssl = |args: &[&str]| {
            let mut c = Command::new("/usr/bin/openssl");
            c.arg("pkcs12").args(args).env("P12_PASS", &self.cert_password).stderr(Stdio::null());
            c
        };
        let ca = ssl(&["-in", &self.cert_file, "-passin", "env:P12_PASS", "-nokeys", "-cacerts"])
            .output()
            .map_err(|e| e.to_string())?;
        if !ca.status.success() {
            return Err("证书无法读取：证书密码错误，或文件不是 .p12".into());
        }
        if !String::from_utf8_lossy(&ca.stdout).contains("BEGIN CERTIFICATE") {
            return Ok(false); // 本来就不含 CA 链
        }
        // 私钥和本人证书分开取，按「私钥在前」拼接：LibreSSL 从 stdin 读时先找私钥，证书在前会被跳过
        let part = |args: &[&str]| -> Result<Vec<u8>, String> {
            let mut a = vec!["-in", self.cert_file.as_str(), "-passin", "env:P12_PASS", "-nodes"];
            a.extend_from_slice(args);
            Ok(ssl(&a).output().map_err(|e| e.to_string())?.stdout)
        };
        let mut pem = part(&["-nocerts"])?;
        pem.extend(part(&["-clcerts", "-nokeys"])?);
        let _ = std::fs::create_dir_all(out.parent().unwrap());
        let out_s = out.to_string_lossy().to_string();
        let mut child = ssl(&["-export", "-descert", "-passout", "env:P12_PASS", "-out", &out_s])
            .stdin(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        child.stdin.take().unwrap().write_all(&pem).map_err(|e| e.to_string())?;
        if !child.wait().map_err(|e| e.to_string())?.success() || !out.exists() {
            return Err("提取本人证书失败".into());
        }
        let _ = std::fs::set_permissions(&out, std::fs::Permissions::from_mode(0o600));
        self.cert_file = out_s;
        Ok(true)
    }

    /// 连接前检查，返回给用户看的错误。
    pub fn validate(&self) -> Result<(), String> {
        if self.server.trim().is_empty() || self.username.trim().is_empty() {
            return Err("请先在 设置 › 账户 中填写服务器和用户名".into());
        }
        if self.password.is_empty() {
            return Err("请先在 设置 › 账户 中填写密码".into());
        }
        if !self.cert_file.is_empty() && !Path::new(&self.cert_file).exists() {
            return Err(format!("找不到证书文件：{}", self.cert_file));
        }
        Ok(())
    }

    fn parse(path: &Path, mut a: Account) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
        let dir = path.parent().unwrap_or(Path::new("/"));
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let v = unquote(v.trim());
            match k.trim() {
                "server_address" => a.server = v,
                "server_port" => a.port = v.parse().unwrap_or(443),
                "username" => a.username = v,
                "password" => a.password = v,
                "cert_password" => a.cert_password = v,
                "cert_file" if !v.is_empty() => {
                    let p = Path::new(&v);
                    a.cert_file = if p.is_absolute() { v } else { dir.join(p).to_string_lossy().into() };
                }
                _ => {}
            }
        }
        Ok(a)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toml_string_roundtrip() {
        for s in ["plain", r#"a"b\c"#, "中文 #不是注释", ""] {
            assert_eq!(unquote(&q(s)), s);
        }
        assert_eq!(unquote("443  # 端口"), "443");
    }
}

#[cfg(test)]
mod cert_tests {
    use super::*;
    use std::process::Command;

    /// 生成「CA + 本人证书」的 p12，验证会被提取成只含本人证书和私钥的 client.p12
    #[test]
    fn strips_ca_chain() {
        let dir = std::env::temp_dir().join(format!("vpn1036-cert-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("HOME", &dir);
        let d = |f: &str| dir.join(f).to_string_lossy().to_string();
        let ssl = |args: &[&str]| assert!(Command::new("/usr/bin/openssl").args(args).output().unwrap().status.success());
        ssl(&["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-subj", "/CN=Test CA", "-keyout", &d("ca.key"), "-out", &d("ca.pem"), "-days", "1"]);
        ssl(&["req", "-newkey", "rsa:2048", "-nodes", "-subj", "/CN=user", "-keyout", &d("u.key"), "-out", &d("u.csr")]);
        ssl(&["x509", "-req", "-in", &d("u.csr"), "-CA", &d("ca.pem"), "-CAkey", &d("ca.key"), "-CAcreateserial", "-out", &d("u.pem"), "-days", "1"]);
        ssl(&["pkcs12", "-export", "-inkey", &d("u.key"), "-in", &d("u.pem"), "-certfile", &d("ca.pem"), "-passout", "pass:pw", "-out", &d("chain.p12")]);

        let mut a = Account { cert_file: d("chain.p12"), cert_password: "pw".into(), ..Default::default() };
        let r = a.strip_ca_chain();
        assert_eq!(r, Ok(true), "{r:?}");
        assert!(a.cert_file.ends_with("client.p12"));
        let ca = Command::new("/usr/bin/openssl")
            .args(["pkcs12", "-in", &a.cert_file, "-passin", "pass:pw", "-nokeys", "-cacerts"])
            .output()
            .unwrap();
        assert!(!String::from_utf8_lossy(&ca.stdout).contains("BEGIN CERTIFICATE"));
        assert_eq!(a.strip_ca_chain(), Ok(false)); // 已是 client.p12，不再处理

        let mut bad = Account { cert_file: d("chain.p12"), cert_password: "wrong".into(), ..Default::default() };
        assert!(bad.strip_ca_chain().is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
