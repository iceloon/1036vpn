<p align="center">
  <img src="docs/icon.png" width="128" alt="1036VPN">
</p>

<h1 align="center">1036VPN</h1>

<p align="center">
  EasyConnect 协议 VPN 的 macOS 菜单栏客户端<br>
  原生 AppKit · Rust 编写 · 内置 <a href="https://github.com/mythologyli/zju-connect">zju-connect</a> 内核
</p>

<p align="center">
  <a href="https://github.com/iceloon/1036vpn/releases/latest"><img src="https://img.shields.io/github/v/release/iceloon/1036vpn?label=%E4%B8%8B%E8%BD%BD&color=1746A0" alt="下载"></a>
  <img src="https://img.shields.io/badge/macOS-12%2B-1746A0" alt="macOS 12+">
  <img src="https://img.shields.io/badge/Apple%20Silicon-arm64-1746A0" alt="arm64">
</p>

---

用来替代 EasyConnect：不用装官方客户端，也不用 Docker。点一下菜单栏的盾牌就能连上公司内网。

## 特性

- **轻量**：app 本体约 0.6 MB，常驻内存约 11 MB，没有 Dock 图标。弹窗和设置窗口在单独的界面进程里，关掉就退出，不留内存
- **两种模式**
  - **独立模式**：用 TUN 接管公司网段和内网域名，不需要其他软件
  - **分流模式**：和 SFM / Clash 等代理软件同时运行。app 只在本机开 SOCKS5 / HTTP 代理，不改系统路由和 DNS；代理软件把内网流量转给它，其他流量照旧走代理软件原来的规则
- **规则来自服务器**：读取 VPN 服务器下发的内网网段和域名，再生成一段提示词，发给 AI agent 改代理软件配置
- **断线自动重连**：会话过期被服务器断开后，自动重连 3 次
- **一键更新**：从本仓库的 Releases 检查新版本，下载后校验 SHA-256 再替换
- **只存在本机**：账户保存在本机 600 权限的配置文件里，不上传，也不读写钥匙串

## 与 EasyConnect 对比

|  | **1036VPN** | EasyConnect 官方客户端 | docker-easyconnect |
| --- | --- | --- | --- |
| 安装体积 | **6.5 MB** 安装包，装好约 15 MB（含内核） | macOS 安装包 125 MB（深信服官网，M7.6.8 及以上版本） | 镜像约 135–216 MB，另需 Docker Desktop |
| 常驻后台 | **无**：内核只在连接时运行，退出 app 全部结束 | EasyMonitor、ECAgentProxy 以 root 常驻，结束后会被自动拉起 | 容器和 Docker 虚拟机常驻 |
| 系统根证书 | **不安装** | 自动安装 Sangfor 根证书（系统和 Firefox），删除后会重新装回 | 不影响本机 |
| 内存占用 | **常驻约 11 MB**，界面打开时另占约 30 MB，关掉即释放 | 有用户反馈 EasyMonitor 长时间运行后超过 1 GB | 取决于 Docker 虚拟机配额 |
| 断线自动重连 | **会话过期后自动重连 3 次** | — | — |
| 分流 | **从服务器读取规则**，生成给 AI agent 的提示词 | 全局接管 | 提供代理端口，分流规则需自己写 |
| 与代理软件共存 | **可以**：分流模式只开本机代理端口，Clash / SFM 开着 TUN 也能用 | 会接管路由和 DNS，与 Clash 等软件的 TUN 模式冲突，通常要先退出代理软件 | 可以，但 Clash 开 TUN 时可能要调整 DNS 劫持 |
| Apple Silicon | **原生 arm64** | 视版本而定 | 原生镜像或 QEMU 模拟 |

<sub>EasyConnect 和 docker-easyconnect 两列来自公开资料（[深信服官网的客户端下载页](https://support.sangfor.com.cn/productSoftware/list?product_id=20&category_id=56)、[Soulike's Blog](https://soulike.tech/article/64)、[Lufs's Blog](https://blog.isteed.cc/post/fuck-easyconnect-on-macos)、[CSDN](https://blog.csdn.net/MatrixGod/article/details/82689446)、[Docker Hub](https://hub.docker.com/r/hagb/docker-easyconnect/tags)、[clash-verge-rev #2573](https://github.com/clash-verge-rev/clash-verge-rev/issues/2573)、[docker-easyconnect #209](https://github.com/docker-easyconnect/docker-easyconnect/issues/209)），不同版本可能有差异；「—」表示没有查到公开说明。1036VPN 的独立模式首次连接需要一次管理员授权，用来写入一条只允许启动内核的 sudoers 规则。</sub>

## 截图

<p align="center">
  <img src="docs/popover.png" width="34%" alt="菜单栏弹窗">
  <img src="docs/settings.png" width="54%" alt="设置">
</p>

## 安装

1. 从 [Releases](https://github.com/iceloon/1036vpn/releases/latest) 下载 `1036VPN-x.y.z.dmg`，把 1036VPN 拖进「应用程序」。
2. app 没有经过 Apple 公证，第一次打开前先在终端执行：

   ```bash
   xattr -dr com.apple.quarantine /Applications/1036VPN.app
   ```

3. 打开后菜单栏会出现盾牌图标。

## 使用

| 步骤 | 操作 |
| --- | --- |
| 1. 填账户 | 盾牌 › 齿轮（设置）› 账户：填服务器、用户名、密码、客户端证书（.p12）和证书密码，改完自动保存 |
| 2. 选模式 | 设置 › 连接方式：默认是独立模式。已经在用 SFM / Clash 的，选分流模式 |
| 3. 连接 | 盾牌 › 点「连接」。弹窗显示「已连接」和连接时长，点代理地址可复制 |

> [!NOTE]
> 单位下发的 `.p12` 证书直接选即可。zju-connect 只认「本人证书 + 私钥」，如果证书里带了 CA 证书链，选好证书时会自动提取后另存为 `client.p12`。

### 独立模式

app 用 TUN 方式自己接管公司网段和内网域名，所有程序都能直接访问内网。第一次连接时会请求一次管理员授权。不要和其他代理软件的 TUN 模式同时开。

### 分流模式

app 只在本机提供两个代理：

```text
SOCKS5  127.0.0.1:1080
HTTP    127.0.0.1:1081
```

这两个端口只监听本机，app 不改系统路由和 DNS，所以可以和 Clash、SFM 等代理软件同时开，包括它们的 TUN 模式。代理软件按规则把公司内网的流量转给这两个端口，其他流量照旧。

在 设置 › 连接方式 里选「分流」，点「获取」，app 会登录一次，读取服务器下发的网段和域名，然后生成一段提示词。把提示词发给 Claude Code、Codex 等 AI agent，让它帮你修改代理软件的分流配置。

## 从源码构建

需要 Rust 工具链和 Xcode 命令行工具。先把 zju-connect 的 macOS 二进制放到 `kernel/zju-connect`，然后：

```bash
./scripts/dmg.sh        # 生成 build/1036VPN.app 和 build/1036VPN-x.y.z.dmg
```

## 文件位置

| 内容 | 路径 |
| --- | --- |
| 账户配置 | `~/Library/Application Support/1036VPN/config.toml` |
| 分流规则缓存 | `~/Library/Application Support/1036VPN/rules.txt` |
| 日志（退出时清空） | `~/Library/Logs/1036VPN/zju-connect.log` |

## 致谢

VPN 协议由 [zju-connect](https://github.com/mythologyli/zju-connect) 实现（AGPL-3.0）。安装包里附带的是它未经修改的官方二进制。
