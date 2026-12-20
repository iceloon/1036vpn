//! 界面进程（`--ui`）：状态优先的弹窗 + 单页滚动的设置窗口（改完自动保存）。
//! 由常驻进程按需启动，状态从 stdin 收，操作从 stdout 发回；弹窗和设置窗口都关掉后退出。

use crate::prefs::Account;
use crate::state::{self, Phase, Update};
use crate::{ipc, kernel, updater, Target};
use objc2::rc::Retained;
use objc2::runtime::Sel;
use objc2::{sel, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::*;
use objc2_foundation::*;
use std::cell::{Cell, RefCell};
use std::time::{Instant, SystemTime};

struct Pop {
    halo: Retained<NSBox>,
    icon: Retained<NSImageView>,
    state: Retained<NSTextField>,
    timer: Retained<NSTextField>,
    meta: Retained<NSTextField>,
    message: Retained<NSTextField>,
    action: Retained<NSButton>,
    chips: Retained<NSStackView>,
    socks: Retained<NSButton>,
    http: Retained<NSButton>,
    update_btn: Retained<NSButton>,
}

struct Settings {
    window: Retained<NSWindow>,
    doc: Retained<NSStackView>,
    headings: Vec<Retained<NSTextField>>,
    server: Retained<NSTextField>,
    port: Retained<NSTextField>,
    username: Retained<NSTextField>,
    password: Retained<NSSecureTextField>,
    cert: Retained<NSTextField>,
    cert_pwd: Retained<NSSecureTextField>,
    account_note: Retained<NSTextField>,
    mode_seg: Retained<NSSegmentedControl>,
    mode_desc: Retained<NSTextField>,
    rules_card: Retained<NSView>,
    rules_sub: Retained<NSTextField>,
    prompt_scroll: Retained<NSScrollView>,
    prompt: Retained<NSTextView>,
    rules_status: Retained<NSTextField>,
    fetch_btn: Retained<NSButton>,
    copy_btn: Retained<NSButton>,
    app_version: Retained<NSTextField>,
    check_btn: Retained<NSButton>,
    install_btn: Retained<NSButton>,
    u_card: Retained<NSView>,
    u_title: Retained<NSTextField>,
    u_notes: Retained<NSTextField>,
    progress: Retained<NSProgressIndicator>,
    auto_check: Retained<NSSwitch>,
    k_version: Retained<NSTextField>,
    k_status: Retained<NSTextField>,
    last_check: Retained<NSTextField>,
}

struct Ui {
    mtm: MainThreadMarker,
    target: Retained<Target>,
    popover: Retained<NSPopover>,
    pop: Pop,
    settings: Option<Settings>,
    /// 盖在菜单栏图标上的透明小窗口：图标在常驻进程里，弹窗靠它对齐
    anchor: RefCell<Option<Retained<NSWindow>>>,
    /// 弹窗上次关闭的时间：点图标关弹窗时它会先自己关掉，紧跟着的「开/关」消息不应再打开它
    closed_at: Cell<Option<Instant>>,
    /// 弹窗打开时每秒刷新连接时长；弹窗关闭后自行停掉
    ticker: RefCell<Option<Retained<NSTimer>>>,
}

thread_local! {
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
    /// 最近一次「复制代理地址」的时间，用来短暂显示「已复制」
    static COPIED: Cell<Option<(Instant, bool)>> = const { Cell::new(None) };
    /// 由常驻进程启动（而不是调试截图）：界面全关掉后退出进程
    static HELPER: Cell<bool> = const { Cell::new(false) };
}

// ---------- 小工具 ----------

fn ns(s: &str) -> Retained<NSString> {
    NSString::from_str(s)
}

fn label(mtm: MainThreadMarker, text: &str, size: f64, secondary: bool) -> Retained<NSTextField> {
    let l = NSTextField::labelWithString(&ns(text), mtm);
    l.setFont(Some(&NSFont::systemFontOfSize(size)));
    if secondary {
        l.setTextColor(Some(&NSColor::secondaryLabelColor()));
    }
    l
}

fn bold(mtm: MainThreadMarker, text: &str, size: f64) -> Retained<NSTextField> {
    let l = NSTextField::labelWithString(&ns(text), mtm);
    l.setFont(Some(&NSFont::boldSystemFontOfSize(size)));
    l
}

fn wrap(mtm: MainThreadMarker, text: &str, size: f64, width: f64) -> Retained<NSTextField> {
    let l = NSTextField::wrappingLabelWithString(&ns(text), mtm);
    l.setFont(Some(&NSFont::systemFontOfSize(size)));
    l.setTextColor(Some(&NSColor::secondaryLabelColor()));
    l.setPreferredMaxLayoutWidth(width);
    l.setSelectable(true);
    l
}

fn button(mtm: MainThreadMarker, title: &str, target: &Target, action: Sel) -> Retained<NSButton> {
    unsafe { NSButton::buttonWithTitle_target_action(&ns(title), Some(target), Some(action), mtm) }
}

/// 无边框、强调色文字的按钮（像链接）
fn link(mtm: MainThreadMarker, title: &str, target: &Target, action: Sel) -> Retained<NSButton> {
    let b = button(mtm, title, target, action);
    b.setBordered(false);
    b.setContentTintColor(Some(&NSColor::linkColor()));
    b
}

fn icon_button(mtm: MainThreadMarker, sym: &str, tip: &str, target: &Target, action: Sel) -> Retained<NSButton> {
    let img = symbol(sym).unwrap_or_else(|| NSImage::new());
    let b = unsafe { NSButton::buttonWithImage_target_action(&img, Some(target), Some(action), mtm) };
    b.setBordered(false);
    b.setSymbolConfiguration(Some(&NSImageSymbolConfiguration::configurationWithPointSize_weight(
        15.0,
        unsafe { NSFontWeightRegular },
    )));
    b.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
    b.setToolTip(Some(&ns(tip)));
    width(&b, 34.0);
    b.heightAnchor().constraintEqualToConstant(28.0).setActive(true);
    b
}

fn stack(mtm: MainThreadMarker, views: &[&NSView], vertical: bool, spacing: f64) -> Retained<NSStackView> {
    let s = NSStackView::stackViewWithViews(&NSArray::from_slice(views), mtm);
    if vertical {
        s.setOrientation(NSUserInterfaceLayoutOrientation::Vertical);
        s.setAlignment(NSLayoutAttribute::Leading);
    } else {
        s.setOrientation(NSUserInterfaceLayoutOrientation::Horizontal);
        s.setAlignment(NSLayoutAttribute::CenterY);
    }
    s.setSpacing(spacing);
    s
}

fn spacer(mtm: MainThreadMarker) -> Retained<NSView> {
    let v = NSView::new(mtm);
    v.setContentHuggingPriority_forOrientation(1.0, NSLayoutConstraintOrientation::Horizontal);
    v
}

fn separator(mtm: MainThreadMarker) -> Retained<NSBox> {
    let b = NSBox::new(mtm);
    b.setBoxType(NSBoxType::Separator);
    b
}

fn width(v: &NSView, w: f64) {
    v.widthAnchor().constraintEqualToConstant(w).setActive(true);
}

fn fill(parent: &NSView, child: &NSView, inset: f64) {
    child
        .widthAnchor()
        .constraintEqualToAnchor_constant(&parent.widthAnchor(), -inset)
        .setActive(true);
}

fn symbol(name: &str) -> Option<Retained<NSImage>> {
    NSImage::imageWithSystemSymbolName_accessibilityDescription(&ns(name), None)
}

fn on_off(b: bool) -> NSControlStateValue {
    if b { NSControlStateValueOn } else { NSControlStateValueOff }
}

fn weight_font(size: f64, semibold: bool) -> Retained<NSFont> {
    NSFont::systemFontOfSize_weight(size, unsafe { if semibold { NSFontWeightSemibold } else { NSFontWeightRegular } })
}

/// 设置页统一宽度与内边距
const PAGE_W: f64 = 560.0;
const PAGE_PAD: f64 = 24.0;
/// 分组内容宽度（页宽 − 两侧页边距 − 两侧分组内边距）
const CARD_INNER: f64 = PAGE_W - 2.0 * PAGE_PAD - 32.0;
/// 设置窗口最大高度，超出部分滚动
const WIN_MAX_H: f64 = 640.0;

/// 让 child 四边贴住 parent
fn pin(parent: &NSView, child: &NSView) {
    child.setTranslatesAutoresizingMaskIntoConstraints(false);
    parent.addSubview(child);
    for c in [
        child.leadingAnchor().constraintEqualToAnchor(&parent.leadingAnchor()),
        child.trailingAnchor().constraintEqualToAnchor(&parent.trailingAnchor()),
        child.topAnchor().constraintEqualToAnchor(&parent.topAnchor()),
        child.bottomAnchor().constraintEqualToAnchor(&parent.bottomAnchor()),
    ] {
        c.setActive(true);
    }
}

/// 圆角分组（系统设置风格）；separated 时行间加分隔线。
/// NSBox 只当背景，高度由里面的 stack 决定。
fn card(mtm: MainThreadMarker, rows: &[&NSView], separated: bool) -> Retained<NSView> {
    let seps: Vec<Retained<NSBox>> = (1..rows.len()).map(|_| separator(mtm)).collect();
    let mut views: Vec<&NSView> = Vec::new();
    for (i, r) in rows.iter().enumerate() {
        if i > 0 && separated {
            views.push(&seps[i - 1]);
        }
        views.push(r);
    }
    let st = stack(mtm, &views, true, if separated { 10.0 } else { 8.0 });
    st.setEdgeInsets(NSEdgeInsets { top: 10.0, left: 16.0, bottom: 10.0, right: 16.0 });
    for v in &views {
        fill(&st, v, 32.0);
    }
    let bg = NSBox::new(mtm);
    bg.setBoxType(NSBoxType::Custom);
    bg.setTitlePosition(NSTitlePosition::NoTitle);
    bg.setCornerRadius(10.0);
    bg.setBorderWidth(1.0);
    bg.setBorderColor(&NSColor::separatorColor().colorWithAlphaComponent(0.5));
    // quaternarySystemFillColor 只在 macOS 14+ 有，旧系统退回到半透明的 quaternaryLabelColor
    let fill = if <NSColor as objc2::ClassType>::class().metaclass().responds_to(sel!(quaternarySystemFillColor)) {
        NSColor::quaternarySystemFillColor()
    } else {
        NSColor::quaternaryLabelColor().colorWithAlphaComponent(0.4)
    };
    bg.setFillColor(&fill);
    let c = NSView::new(mtm);
    pin(&c, &bg);
    pin(&c, &st);
    c
}

/// 大标题（区块名）
fn heading(mtm: MainThreadMarker, text: &str) -> Retained<NSTextField> {
    let l = NSTextField::labelWithString(&ns(text), mtm);
    l.setFont(Some(&NSFont::systemFontOfSize_weight(20.0, unsafe { NSFontWeightBold })));
    l
}

/// 分组里的一行：左侧标题，右侧内容靠右
fn row(mtm: MainThreadMarker, title: &NSView, views: &[&NSView]) -> Retained<NSStackView> {
    let sp = spacer(mtm);
    let mut all: Vec<&NSView> = vec![title, &sp];
    all.extend_from_slice(views);
    let r = stack(mtm, &all, false, 8.0);
    r.heightAnchor().constraintGreaterThanOrEqualToConstant(26.0).setActive(true);
    r
}

fn titled(mtm: MainThreadMarker, title: &str, views: &[&NSView]) -> Retained<NSStackView> {
    row(mtm, &label(mtm, title, 13.0, false), views)
}

/// 分组行里右对齐、无边框的输入框；离开输入框或回车即触发保存
fn row_field(f: &NSTextField, w: f64, target: &Target) {
    f.setBordered(false);
    f.setBezeled(false);
    f.setDrawsBackground(false);
    f.setAlignment(NSTextAlignment::Right);
    f.setPlaceholderString(Some(&ns("必填")));
    width(f, w);
    unsafe {
        f.setTarget(Some(target));
        f.setAction(Some(sel!(saveAccount:)));
    }
    if let Some(c) = f.cell() {
        c.setSendsActionOnEndEditing(true);
    }
}

/// 分组下方的说明文字
fn note(mtm: MainThreadMarker, text: &str) -> Retained<NSTextField> {
    wrap(mtm, text, 11.5, PAGE_W - 2.0 * PAGE_PAD - 16.0)
}

fn note_box(mtm: MainThreadMarker, views: &[&NSView]) -> Retained<NSStackView> {
    let s = stack(mtm, views, true, 4.0);
    s.setEdgeInsets(NSEdgeInsets { top: 0.0, left: 8.0, bottom: 0.0, right: 8.0 });
    s
}

// ---------- 构建 ----------

pub fn setup(mtm: MainThreadMarker, target: Retained<Target>) {
    let (popover, pop) = build_popover(mtm, &target);
    unsafe {
        NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
            &target,
            sel!(popoverClosed:),
            Some(NSPopoverDidCloseNotification),
            Some(&popover),
        );
    }
    UI.with(|u| {
        *u.borrow_mut() = Some(Ui {
            mtm,
            target,
            popover,
            pop,
            settings: None,
            anchor: RefCell::new(None),
            closed_at: Cell::new(None),
            ticker: RefCell::new(None),
        });
    });
    state::set_refresh(refresh);
}

/// 作为界面进程运行：读常驻进程发来的消息，直到界面全部关掉
pub fn run_helper(mtm: MainThreadMarker, target: Retained<Target>) {
    HELPER.with(|h| h.set(true));
    setup(mtm, target);
    std::thread::spawn(|| {
        use std::io::BufRead;
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            dispatch2::DispatchQueue::main().exec_async(move || on_message(&line));
        }
        std::process::exit(0); // 常驻进程退出了
    });
}

fn on_message(line: &str) {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { return };
    match v["t"].as_str() {
        Some("state") => ipc::apply(&v),
        Some("mem") => {
            state::set_mem(v["app"].as_u64(), v["kernel"].as_u64());
            UI.with(|u| {
                if let Some(u) = u.borrow().as_ref() {
                    set_timer_line(&u.pop, &state::read(|s| s.phase.clone()));
                }
            });
        }
        Some("popover") => {
            let n = |i: usize| v["anchor"][i].as_f64().unwrap_or(0.0);
            toggle_popover(NSRect::new(NSPoint::new(n(0), n(1)), NSSize::new(n(2), n(3))));
        }
        Some("settings") => open_settings(v["section"].as_u64().unwrap_or(0) as usize),
        Some("close") => std::process::exit(0),
        // 调试：代替鼠标点「连接」按钮 / 打印界面进程里的状态副本
        #[cfg(debug_assertions)]
        Some("debug") => match v["do"].as_str() {
            Some("connect") => toggle_connect(),
            _ => state::read(|s| {
                let phase = match &s.phase {
                    Phase::Idle => "Idle".to_string(),
                    Phase::Connecting(m) => format!("Connecting: {m}"),
                    Phase::Connected(_) => "Connected".to_string(),
                    Phase::Error(e) => format!("Error: {e}"),
                };
                eprintln!("UI-PROCESS sees phase [{phase}] mem_app {:?} kernel_version {:?}", s.ext.mem_app, s.kernel_version);
            }),
        },
        _ => {}
    }
}

/// 给常驻进程发一个动作
fn send(action: &str) {
    if HELPER.with(|h| h.get()) {
        use std::io::Write;
        // 常驻进程已退出时写会失败：忽略，随后 stdin 读到 EOF 就退出
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{action}").and_then(|_| out.flush());
    }
}

/// 弹窗和设置窗口都不在了就退出，把界面占的内存全部还给系统
fn exit_if_idle() {
    if !HELPER.with(|h| h.get()) {
        return;
    }
    let busy = UI.with(|u| {
        let u = u.borrow();
        let Some(u) = u.as_ref() else { return false };
        u.popover.isShown() || u.settings.as_ref().is_some_and(|s| s.window.isVisible())
    });
    if !busy {
        std::process::exit(0);
    }
}

pub fn popover_closed() {
    UI.with(|u| {
        if let Some(u) = u.borrow().as_ref() {
            u.closed_at.set(Some(Instant::now()));
            if let Some(w) = u.anchor.borrow_mut().take() {
                w.orderOut(None);
            }
        }
    });
    dispatch2::DispatchQueue::main().exec_async(exit_if_idle);
}

fn build_popover(mtm: MainThreadMarker, t: &Target) -> (Retained<NSPopover>, Pop) {
    // 状态图标：带一圈同色的淡光晕
    let icon = NSImageView::new(mtm);
    icon.setSymbolConfiguration(Some(&NSImageSymbolConfiguration::configurationWithPointSize_weight(
        40.0,
        unsafe { NSFontWeightRegular },
    )));
    let halo = NSBox::new(mtm);
    halo.setBoxType(NSBoxType::Custom);
    halo.setTitlePosition(NSTitlePosition::NoTitle);
    halo.setBorderWidth(0.0);
    halo.setCornerRadius(38.0);
    let badge = NSView::new(mtm);
    width(&badge, 76.0);
    badge.heightAnchor().constraintEqualToConstant(76.0).setActive(true);
    pin(&badge, &halo);
    icon.setTranslatesAutoresizingMaskIntoConstraints(false);
    badge.addSubview(&icon);
    icon.centerXAnchor().constraintEqualToAnchor(&badge.centerXAnchor()).setActive(true);
    icon.centerYAnchor().constraintEqualToAnchor(&badge.centerYAnchor()).setActive(true);

    let state = NSTextField::labelWithString(&ns(""), mtm);
    state.setFont(Some(&weight_font(22.0, true)));
    let timer = label(mtm, "", 13.0, true);
    timer.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(13.0, unsafe { NSFontWeightMedium })));
    let meta = label(mtm, "", 12.0, true);
    meta.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
    let message = wrap(mtm, "", 11.5, 248.0);
    message.setAlignment(NSTextAlignment::Center);
    message.setTextColor(Some(&NSColor::systemRedColor()));

    let action = button(mtm, "连接", t, sel!(toggleConnect:));
    action.setControlSize(NSControlSize::Large);
    action.setFont(Some(&weight_font(14.0, true)));

    let chip = |title: &str, sel: Sel| {
        let b = button(mtm, title, t, sel);
        b.setBezelStyle(NSBezelStyle::Badge);
        b.setControlSize(NSControlSize::Small);
        b.setFont(Some(&NSFont::monospacedSystemFontOfSize_weight(11.0, unsafe { NSFontWeightRegular })));
        b.setToolTip(Some(&ns("点击复制")));
        b
    };
    let socks = chip("", sel!(copySocks:));
    let http = chip("", sel!(copyHttp:));
    let chips = stack(mtm, &[&socks, &http], true, 6.0);
    chips.setAlignment(NSLayoutAttribute::CenterX);

    let logs = icon_button(mtm, "doc.text", "查看日志", t, sel!(openLogs:));
    let settings = icon_button(mtm, "gearshape", "设置", t, sel!(openSettings:));
    let update_btn = icon_button(mtm, "arrow.down.circle", "检查更新", t, sel!(openKernel:));
    let quit = icon_button(mtm, "power", "退出（断开 VPN）", t, sel!(quit:));
    let footer = stack(mtm, &[&logs, &settings, &update_btn, &quit], false, 0.0);
    footer.setDistribution(NSStackViewDistribution::EqualSpacing);
    let sep = separator(mtm);

    let root = stack(mtm, &[&badge, &state, &timer, &meta, &message, &action, &chips, &sep, &footer], true, 4.0);
    root.setAlignment(NSLayoutAttribute::CenterX);
    root.setEdgeInsets(NSEdgeInsets { top: 20.0, left: 16.0, bottom: 10.0, right: 16.0 });
    root.setCustomSpacing_afterView(10.0, &badge);
    root.setCustomSpacing_afterView(2.0, &state);
    root.setCustomSpacing_afterView(14.0, &meta);
    root.setCustomSpacing_afterView(14.0, &message);
    root.setCustomSpacing_afterView(14.0, &action);
    root.setCustomSpacing_afterView(12.0, &chips);
    root.setCustomSpacing_afterView(6.0, &sep);
    width(&root, 280.0);
    for v in [&*action as &NSView, &sep, &footer] {
        fill(&root, v, 32.0);
    }

    let vc = NSViewController::new(mtm);
    vc.setView(&root);
    let popover = NSPopover::new(mtm);
    popover.setBehavior(NSPopoverBehavior::Transient);
    popover.setAnimates(true);
    popover.setContentViewController(Some(&vc));

    (popover, Pop { halo, icon, state, timer, meta, message, action, chips, socks, http, update_btn })
}

fn build_settings(mtm: MainThreadMarker, t: &Target) -> Settings {
    // ---- 账户 ----
    let server = NSTextField::textFieldWithString(&ns(""), mtm);
    row_field(&server, 260.0, t);
    server.setPlaceholderString(Some(&ns("vpn.example.com")));
    let port = NSTextField::textFieldWithString(&ns(""), mtm);
    row_field(&port, 80.0, t);
    port.setPlaceholderString(Some(&ns("443")));
    let username = NSTextField::textFieldWithString(&ns(""), mtm);
    row_field(&username, 260.0, t);
    let password = NSSecureTextField::new(mtm);
    row_field(&password, 260.0, t);
    let cert = label(mtm, "", 12.0, true);
    cert.setPlaceholderString(Some(&ns("未选择（服务器要求时必填）")));
    cert.setLineBreakMode(NSLineBreakMode::ByTruncatingHead);
    cert.setAlignment(NSTextAlignment::Right);
    cert.setContentCompressionResistancePriority_forOrientation(250.0, NSLayoutConstraintOrientation::Horizontal);
    cert.widthAnchor().constraintLessThanOrEqualToConstant(240.0).setActive(true);
    let cert_pwd = NSSecureTextField::new(mtm);
    row_field(&cert_pwd, 260.0, t);
    cert_pwd.setPlaceholderString(Some(&ns("没有可不填")));
    let account_card = card(
        mtm,
        &[
            &titled(mtm, "服务器", &[&server]),
            &titled(mtm, "端口", &[&port]),
            &titled(mtm, "用户名", &[&username]),
            &titled(mtm, "密码", &[&password]),
            &titled(mtm, "客户端证书", &[&cert, &link(mtm, "选择…", t, sel!(chooseCert:))]),
            &titled(mtm, "证书密码", &[&cert_pwd]),
        ],
        true,
    );
    let account_note = note(mtm, "");
    let account_notes = note_box(mtm, &[&account_note]);

    // ---- 连接方式 ----
    let labels = NSArray::from_retained_slice(&[ns("独立"), ns("分流")]);
    let mode_seg = unsafe {
        NSSegmentedControl::segmentedControlWithLabels_trackingMode_target_action(
            &labels,
            NSSegmentSwitchTracking::SelectOne,
            Some(t),
            Some(sel!(modeChanged:)),
            mtm,
        )
    };
    let mode_desc = wrap(mtm, "", 12.0, CARD_INNER);
    let mode_card = card(mtm, &[&titled(mtm, "模式", &[&mode_seg]), &mode_desc], true);

    let rules_sub = wrap(mtm, "", 11.5, 250.0);
    let rules_title = stack(mtm, &[&label(mtm, "分流规则", 13.0, false), &rules_sub], true, 2.0);
    let fetch_btn = button(mtm, "获取", t, sel!(fetchRules:));
    let copy_btn = button(mtm, "复制提示词", t, sel!(copyPrompt:));
    copy_btn.setBezelColor(Some(&NSColor::controlAccentColor()));
    let scroll = NSTextView::scrollableTextView(mtm);
    let prompt: Retained<NSTextView> = scroll.documentView().unwrap().downcast().unwrap();
    prompt.setEditable(false);
    prompt.setSelectable(true);
    prompt.setFont(NSFont::userFixedPitchFontOfSize(10.5).as_deref());
    prompt.setTextContainerInset(NSSize::new(4.0, 6.0));
    scroll.setBorderType(NSBorderType::LineBorder);
    width(&scroll, CARD_INNER);
    scroll.heightAnchor().constraintEqualToConstant(120.0).setActive(true);
    let rules_card = card(mtm, &[&row(mtm, &rules_title, &[&fetch_btn, &copy_btn]), &scroll], false);
    let rules_status = wrap(mtm, "", 11.5, PAGE_W - 2.0 * PAGE_PAD - 16.0);
    let mode_notes = note_box(mtm, &[&rules_status, &label(mtm, "切换模式后，下次连接时生效。", 11.5, true)]);

    // ---- 内核与更新 ----
    let app_version = label(mtm, "", 13.0, true);
    let check_btn = button(mtm, "检查更新", t, sel!(checkUpdate:));
    let install_btn = button(mtm, "更新", t, sel!(installUpdate:));
    install_btn.setBezelColor(Some(&NSColor::controlAccentColor()));
    let auto_check = NSSwitch::new(mtm);
    auto_check.setControlSize(NSControlSize::Small);
    unsafe {
        auto_check.setTarget(Some(t));
        auto_check.setAction(Some(sel!(prefChanged:)));
    }
    let k_version = label(mtm, "", 13.0, true);
    let k_status = label(mtm, "", 13.0, true);
    let main_card = card(
        mtm,
        &[
            &titled(mtm, "1036VPN", &[&app_version, &check_btn, &install_btn]),
            &titled(mtm, "自动检查更新", &[&auto_check]),
            &titled(mtm, "VPN 内核", &[&k_version, &k_status]),
        ],
        true,
    );
    let u_title = bold(mtm, "", 13.0);
    let u_notes = wrap(mtm, "", 11.5, CARD_INNER);
    let progress = NSProgressIndicator::new(mtm);
    progress.setStyle(NSProgressIndicatorStyle::Bar);
    progress.setIndeterminate(false);
    progress.setMinValue(0.0);
    progress.setMaxValue(1.0);
    width(&progress, CARD_INNER);
    let u_card = card(mtm, &[&u_title, &u_notes, &progress], false);
    let last_check = label(mtm, "", 11.5, true);
    let repo = link(mtm, updater::project_page().trim_start_matches("https://"), t, sel!(openProject:));
    repo.setFont(Some(&NSFont::systemFontOfSize(11.5)));
    let kernel_notes = note_box(mtm, &[&stack(mtm, &[&last_check, &repo], false, 6.0)]);

    // ---- 整页 ----
    let headings = vec![heading(mtm, "账户"), heading(mtm, "连接方式"), heading(mtm, "内核与更新")];
    let views: [&NSView; 11] = [
        &headings[0], &account_card, &account_notes,
        &headings[1], &mode_card, &rules_card, &mode_notes,
        &headings[2], &u_card, &main_card, &kernel_notes,
    ];
    let doc = stack(mtm, &views, true, 8.0);
    doc.setEdgeInsets(NSEdgeInsets { top: 12.0, left: PAGE_PAD, bottom: 28.0, right: PAGE_PAD });
    width(&doc, PAGE_W);
    for v in views {
        fill(&doc, v, 2.0 * PAGE_PAD);
    }
    doc.setCustomSpacing_afterView(26.0, &account_notes);
    doc.setCustomSpacing_afterView(26.0, &mode_notes);
    for h in &headings {
        doc.setCustomSpacing_afterView(10.0, h);
    }

    let scroll_view = NSScrollView::new(mtm);
    scroll_view.setHasVerticalScroller(true);
    scroll_view.setAutohidesScrollers(true);
    scroll_view.setDrawsBackground(false);
    scroll_view.setDocumentView(Some(&doc));
    doc.setTranslatesAutoresizingMaskIntoConstraints(false);
    let clip = scroll_view.contentView();
    doc.topAnchor().constraintEqualToAnchor(&clip.topAnchor()).setActive(true);
    doc.leadingAnchor().constraintEqualToAnchor(&clip.leadingAnchor()).setActive(true);
    scroll_view.setFrameSize(NSSize::new(PAGE_W, WIN_MAX_H));

    let vc = NSViewController::new(mtm);
    vc.setView(&scroll_view);
    let window = NSWindow::windowWithContentViewController(&vc);
    window.setTitle(&ns("1036VPN 设置"));
    window.setStyleMask(NSWindowStyleMask::Titled | NSWindowStyleMask::Closable);
    unsafe { window.setReleasedWhenClosed(false) };
    // 关窗前结束编辑，让正在输入的内容也能自动保存
    unsafe {
        NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
            t,
            sel!(settingsWillClose:),
            Some(NSWindowWillCloseNotification),
            Some(&window),
        );
    }

    Settings {
        window, doc, headings, server, port, username, password, cert, cert_pwd, account_note,
        mode_seg, mode_desc, rules_card, rules_sub, prompt_scroll: scroll, prompt, rules_status,
        fetch_btn, copy_btn, app_version, check_btn, install_btn, u_card, u_title, u_notes, progress,
        auto_check, k_version, k_status, last_check,
    }
}

// ---------- 刷新 ----------

fn elapsed(since: SystemTime) -> String {
    let s = SystemTime::now().duration_since(since).map(|d| d.as_secs()).unwrap_or(0);
    format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

fn mb(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1_048_576.0)
}

/// 状态标题下面那一行：已连接为「时长 · 内存合计」，连接中为进度，其余为 app 自己的内存；
/// 悬停显示内存明细（独立模式下内核是 root 进程，读不到，只算 app）
fn set_timer_line(p: &Pop, phase: &Phase) {
    let (app, kernel_mem) = state::read(|s| (s.ext.mem_app, s.ext.mem_kernel));
    let connected = matches!(phase, Phase::Connected(_));
    let kernel_mem = kernel_mem.filter(|_| connected);
    let total = app.map(|a| a + kernel_mem.unwrap_or(0));
    let tip = app.map(|a| {
        let mut t = format!("内存：1036VPN {}", mb(a));
        match kernel_mem {
            Some(k) => t += &format!(" · 内核 {}", mb(k)),
            None if connected => t += "（独立模式下内核是 root 进程，读不到）",
            None => {}
        }
        // 这个弹窗所在的界面进程只在界面开着时存在
        if let Some(ui) = kernel::footprint(std::process::id() as i32) {
            t += &format!("\n界面开着时另占 {}，关掉即释放", mb(ui));
        }
        t
    });
    let text = match phase {
        Phase::Connected(t) => match total {
            Some(m) => format!("{} · {}", elapsed(*t), mb(m)),
            None => elapsed(*t),
        },
        Phase::Connecting(step) => step.clone(),
        _ => total.map(mb).unwrap_or_default(),
    };
    p.timer.setStringValue(&ns(&text));
    p.timer.setToolTip(tip.as_deref().map(ns).as_deref());
    p.timer.setHidden(text.is_empty());
}

fn chip_titles(p: &Pop) {
    let copied = COPIED.with(|c| c.get()).filter(|(t, _)| t.elapsed().as_millis() < 1200);
    let socks = if matches!(copied, Some((_, true))) { "已复制".to_string() } else { format!("SOCKS5 {}", kernel::SOCKS) };
    let http = if matches!(copied, Some((_, false))) { "已复制".to_string() } else { format!("HTTP {}", kernel::HTTP) };
    p.socks.setTitle(&ns(&socks));
    p.http.setTitle(&ns(&http));
}

pub fn refresh() {
    UI.with(|u| {
        let u = u.borrow();
        let Some(u) = u.as_ref() else { return };
        fill_popover(u);
        if let Some(s) = &u.settings {
            let (kver, update, rules_status, ext) =
                state::read(|s| (s.kernel_version.clone(), s.update.clone(), s.rules_status.clone(), s.ext.clone()));
            refresh_mode(s, &rules_status, &ext);
            refresh_kernel(s, &kver, &update, &ext);
        }
    });
}

/// 按当前状态填好弹窗内容，并把弹窗调到内容大小
fn fill_popover(u: &Ui) {
    let (phase, update, ext) = state::read(|s| (s.phase.clone(), s.update.clone(), s.ext.clone()));
    {
        let p = &u.pop;

        let (sym, title, tone) = match &phase {
            Phase::Idle => ("shield.slash", "未连接", NSColor::secondaryLabelColor()),
            Phase::Connecting(_) => ("shield.lefthalf.filled", "正在连接…", NSColor::systemOrangeColor()),
            Phase::Connected(_) => ("checkmark.shield", "已连接", NSColor::systemGreenColor()),
            Phase::Error(_) => ("exclamationmark.shield", "连接失败", NSColor::systemRedColor()),
        };
        p.icon.setImage(symbol(sym).as_deref());
        p.icon.setContentTintColor(Some(&tone));
        let glow = if matches!(phase, Phase::Idle) { 0.08 } else { 0.16 };
        p.halo.setFillColor(&tone.colorWithAlphaComponent(glow));
        p.state.setStringValue(&ns(title));

        set_timer_line(p, &phase);

        let mode = if matches!(phase, Phase::Connected(_)) { ext.running_standalone } else { ext.standalone };
        let server = Account::server();
        p.meta.setStringValue(&ns(&if server.is_empty() {
            "还没有填写账户，点下方齿轮去设置".to_string()
        } else {
            format!("{} · {server}", if mode { "独立模式" } else { "分流模式" })
        }));

        let err = match &phase {
            Phase::Error(e) => Some(e.as_str()),
            _ => None,
        };
        p.message.setStringValue(&ns(err.unwrap_or("")));
        p.message.setHidden(err.is_none());

        let (act, primary) = match &phase {
            Phase::Idle => ("连接", true),
            Phase::Error(_) => ("重试", true),
            Phase::Connecting(_) => ("取消", false),
            Phase::Connected(_) => ("断开连接", false),
        };
        p.action.setTitle(&ns(act));
        p.action.setKeyEquivalent(&ns(if primary { "\r" } else { "" }));

        p.chips.setHidden(!matches!(phase, Phase::Connected(_)));
        chip_titles(p);
        // 各状态内容高度不同：弹窗跟着内容收放，不留空白
        if let Some(vc) = u.popover.contentViewController() {
            let root = vc.view();
            root.layoutSubtreeIfNeeded();
            u.popover.setContentSize(root.fittingSize());
        }

        let (usym, tip, tint) = match &update {
            Update::Available(r) => ("arrow.down.circle.fill", format!("新版本 {} 可用", r.version), NSColor::controlAccentColor()),
            Update::Working { .. } => ("arrow.down.circle.fill", "正在更新…".into(), NSColor::controlAccentColor()),
            _ => ("arrow.down.circle", "内核与更新".into(), NSColor::secondaryLabelColor()),
        };
        p.update_btn.setImage(symbol(usym).as_deref());
        p.update_btn.setToolTip(Some(&ns(&tip)));
        p.update_btn.setContentTintColor(Some(&tint));
    }
}

fn refresh_mode(s: &Settings, rules_status: &str, ext: &state::Ext) {
    let standalone = ext.standalone;
    s.mode_seg.setSelectedSegment(if standalone { 0 } else { 1 });
    s.mode_desc.setStringValue(&ns(&if standalone {
        "由本 app 接管公司网段和内网域名，不需要其他代理软件。首次连接会请求一次管理员授权；\
         与 SFM / Clash 等软件的 TUN 模式同时开启可能冲突。"
            .to_string()
    } else {
        format!(
            "本机只提供 SOCKS5 {} / HTTP {}，由你的代理软件按规则分流。把提示词发给 AI agent，让它改代理软件的配置。",
            kernel::SOCKS,
            kernel::HTTP
        )
    }));
    s.rules_card.setHidden(standalone);
    let rules = crate::rules::load();
    s.rules_sub.setStringValue(&ns(&match &rules {
        None => "还没有规则。点「获取」用你的账户登录一次（约 10 秒）读取；已连接时会短暂断开再自动重连。".to_string(),
        Some((when, list)) => format!("{} 条 · {when} 读取自 VPN 服务器", list.len()),
    }));
    s.prompt_scroll.setHidden(rules.is_none());
    s.copy_btn.setHidden(rules.is_none());
    s.fetch_btn.setTitle(&ns(if rules.is_some() { "重新获取" } else { "获取" }));
    s.fetch_btn.setEnabled(!ext.fetching);
    s.rules_status.setStringValue(&ns(rules_status));
    s.rules_status.setHidden(standalone || rules_status.is_empty());
    let text = agent_prompt().unwrap_or_default();
    if s.prompt.string().to_string() != text {
        s.prompt.setString(&ns(&text)); // 只在内容变化时设置，避免滚动位置被重置
    }
}

fn refresh_kernel(s: &Settings, kver: &Option<String>, update: &Update, ext: &state::Ext) {
    s.auto_check.setState(on_off(ext.auto_check));
    s.k_version.setStringValue(&ns(&format!("zju-connect {}", kver.as_deref().unwrap_or("未安装"))));
    let running = ext.running;
    s.k_status.setStringValue(&ns(if running { "● 运行中" } else { "未运行" }));
    s.k_status.setTextColor(Some(&*if running { NSColor::systemGreenColor() } else { NSColor::secondaryLabelColor() }));

    let v = format!("v{}", updater::VERSION);
    let (version, title, notes, progress) = match update {
        Update::Idle => (v, String::new(), String::new(), None),
        Update::Checking => (format!("{v} · 正在检查…"), String::new(), String::new(), None),
        Update::UpToDate => (format!("{v} · 已是最新"), String::new(), String::new(), None),
        Update::Available(r) => {
            let body: Vec<&str> = r.notes.lines().filter(|l| !l.trim().is_empty()).take(6).collect();
            (
                v,
                format!("发现新版本 {}", r.version),
                format!("发布于 {} · {:.1} MB\n{}", r.published, r.size as f64 / 1e6, body.join("\n")),
                None,
            )
        }
        Update::Working { release, step, progress } => {
            (v, format!("正在更新到 {}", release.version), step.clone(), Some(*progress))
        }
        Update::Failed(e) => (v, "检查/更新失败".into(), e.clone(), None),
    };
    let working = matches!(update, Update::Working { .. });
    s.app_version.setStringValue(&ns(&version));
    s.u_card.setHidden(title.is_empty());
    s.u_title.setStringValue(&ns(&title));
    s.u_notes.setStringValue(&ns(&notes));
    s.u_notes.setHidden(notes.is_empty());
    s.progress.setHidden(progress.is_none());
    s.progress.setDoubleValue(progress.unwrap_or(0.0));
    if let Update::Available(r) = update {
        s.install_btn.setTitle(&ns(&format!("更新到 {}", r.version)));
    }
    s.install_btn.setHidden(!matches!(update, Update::Available(_)));
    s.check_btn.setHidden(matches!(update, Update::Available(_)));
    s.check_btn.setEnabled(!working && !matches!(update, Update::Checking));
    let last = ext.last_check;
    s.last_check.setStringValue(&ns(&if last > 0 {
        let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(last as u64);
        format!("上次检查 {} ·", state::fmt_time(t, true))
    } else {
        "尚未检查更新 ·".into()
    }));
}

/// 弹窗打开期间每秒调用：只更新连接时长和「已复制」提示
pub fn tick() {
    UI.with(|u| {
        let u = u.borrow();
        let Some(u) = u.as_ref() else { return };
        if !u.popover.isShown() {
            if let Some(t) = u.ticker.borrow_mut().take() {
                t.invalidate();
            }
            return;
        }
        set_timer_line(&u.pop, &state::read(|s| s.phase.clone()));
        chip_titles(&u.pop);
    });
    send("mem"); // 让常驻进程发一次最新的内存数字
}

// ---------- 动作 ----------

fn activate(mtm: MainThreadMarker) {
    #[allow(deprecated)]
    NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
}

/// 在菜单栏图标（屏幕坐标 anchor）下方开/关弹窗
pub fn toggle_popover(anchor: NSRect) {
    let shown = UI.with(|u| {
        let u = u.borrow();
        let Some(u) = u.as_ref() else { return false };
        if u.popover.isShown() {
            u.popover.close();
            return false;
        }
        if u.closed_at.get().is_some_and(|t| t.elapsed().as_millis() < 250) {
            return false;
        }
        let w = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(u.mtm),
                anchor,
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        unsafe { w.setReleasedWhenClosed(false) };
        w.setOpaque(false);
        w.setBackgroundColor(Some(&NSColor::clearColor()));
        w.setIgnoresMouseEvents(true);
        w.setLevel(NSStatusWindowLevel);
        // 全屏 app 和其他桌面空间里也要能弹出来
        w.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::Transient,
        );
        w.orderFrontRegardless();
        let Some(view) = w.contentView() else { return false };
        fill_popover(u); // 先填好内容再显示，弹窗一出来就是最终大小
        activate(u.mtm);
        u.popover.showRelativeToRect_ofView_preferredEdge(view.bounds(), &view, NSRectEdge::MinY);
        *u.anchor.borrow_mut() = Some(w);
        let mut ticker = u.ticker.borrow_mut();
        if ticker.is_none() {
            *ticker = Some(unsafe {
                NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
                    1.0,
                    &u.target,
                    sel!(tick:),
                    None,
                    true,
                )
            });
        }
        true
    });
    if shown {
        send("shown");
        #[cfg(debug_assertions)]
        dispatch2::DispatchQueue::main().exec_async(move || {
            UI.with(|u| {
                let u = u.borrow();
                let u = u.as_ref().unwrap();
                let w = u.popover.contentViewController().and_then(|vc| vc.view().window());
                eprintln!(
                    "GEOM anchor {:?} | popover window {:?} | key {:?} | app active {}",
                    anchor,
                    w.as_ref().map(|w| w.frame()),
                    w.as_ref().map(|w| w.isKeyWindow()),
                    NSApplication::sharedApplication(u.mtm).isActive()
                );
            })
        });
    }
}

pub fn toggle_connect() {
    send("connect");
}

pub fn fetch_rules() {
    send("fetch_rules");
}

pub fn check_update() {
    send("check_update");
}

pub fn copy_proxy(socks: bool) {
    let pb = NSPasteboard::generalPasteboard();
    pb.clearContents();
    let addr = if socks { kernel::SOCKS } else { kernel::HTTP };
    unsafe { pb.setString_forType(&ns(addr), NSPasteboardTypeString) };
    COPIED.with(|c| c.set(Some((Instant::now(), socks))));
    UI.with(|u| {
        if let Some(u) = u.borrow().as_ref() {
            chip_titles(&u.pop);
        }
    });
}

/// 打开设置窗口并滚动到指定区块（0 账户 / 1 连接方式 / 2 内核与更新）
pub fn open_settings(section: usize) {
    UI.with(|u| {
        let mut u = u.borrow_mut();
        let Some(u) = u.as_mut() else { return };
        u.popover.close();
        let first = u.settings.is_none();
        if first {
            u.settings = Some(build_settings(u.mtm, &u.target));
        }
        let s = u.settings.as_ref().unwrap();
        if !s.window.isVisible() {
            let a = Account::load();
            s.server.setStringValue(&ns(&a.server));
            s.port.setStringValue(&ns(&a.port.to_string()));
            s.username.setStringValue(&ns(&a.username));
            s.password.setStringValue(&ns(&a.password));
            s.cert.setStringValue(&ns(&a.cert_file));
            s.cert_pwd.setStringValue(&ns(&a.cert_password));
            set_account_note(s, "", false);
        }
        if first {
            s.window.center();
        }
        s.window.makeKeyAndOrderFront(None);
        activate(u.mtm);
    });
    refresh();
    with_settings(|s, _| {
        // 窗口高度跟内容走，最多 WIN_MAX_H，超出滚动
        s.doc.layoutSubtreeIfNeeded();
        let h = s.doc.fittingSize().height.min(WIN_MAX_H);
        let old = s.window.frame();
        let mut new = s.window.frameRectForContentRect(NSRect::new(old.origin, NSSize::new(PAGE_W, h)));
        new.origin.y = old.origin.y + old.size.height - new.size.height;
        s.window.setFrame_display(new, true);
        s.doc.layoutSubtreeIfNeeded();
        // 文档视图不是 flipped：y 从底部算起，把目标标题的上沿对齐到可视区顶部
        let doc_h = s.doc.frame().size.height;
        let top = if section == 0 {
            doc_h
        } else {
            let f = s.headings[section.min(2)].frame();
            f.origin.y + f.size.height + 12.0
        };
        let visible = s.doc.visibleRect().size.height;
        s.doc.scrollPoint(NSPoint::new(0.0, (top - visible).clamp(0.0, (doc_h - visible).max(0.0))));
        s.window.makeFirstResponder(None);
    });
}

pub fn open_kernel_section() {
    open_settings(2);
    if matches!(state::read(|s| s.update.clone()), Update::Idle | Update::Failed(_)) {
        send("check_update");
    }
}

fn with_settings(f: impl FnOnce(&Settings, MainThreadMarker)) {
    UI.with(|u| {
        if let Some(u) = u.borrow().as_ref() {
            if let Some(s) = &u.settings {
                f(s, u.mtm);
            }
        }
    });
}

fn pick_file(mtm: MainThreadMarker, message: &str) -> Option<String> {
    let panel = NSOpenPanel::openPanel(mtm);
    panel.setMessage(Some(&ns(message)));
    panel.setCanChooseDirectories(false);
    panel.setAllowsMultipleSelection(false);
    activate(mtm);
    if panel.runModal() != NSModalResponseOK {
        return None;
    }
    panel.URL()?.path().map(|p| p.to_string())
}

pub fn choose_cert() {
    let mut picked = false;
    with_settings(|s, mtm| {
        if let Some(p) = pick_file(mtm, "选择客户端证书（.p12 / .pfx）") {
            s.cert.setStringValue(&ns(&p));
            picked = true;
        }
    });
    if picked {
        save_account();
    }
}

const ACCOUNT_HINT: &str = "修改后自动保存，只存在本机 ~/Library/Application Support/1036VPN/config.toml（权限 600）。\
                            带 CA 链的 .p12 证书会自动处理。";

fn set_account_note(s: &Settings, text: &str, error: bool) {
    s.account_note.setStringValue(&ns(if text.is_empty() { ACCOUNT_HINT } else { text }));
    s.account_note.setTextColor(Some(&*if error { NSColor::systemRedColor() } else { NSColor::secondaryLabelColor() }));
}

/// 输入框结束编辑、选完证书、关窗时调用；内容没变就什么也不做
pub fn save_account() {
    with_settings(|s, _| {
        let mut a = Account {
            server: s.server.stringValue().to_string().trim().to_string(),
            port: s.port.stringValue().to_string().trim().parse().unwrap_or(443),
            username: s.username.stringValue().to_string().trim().to_string(),
            password: s.password.stringValue().to_string(),
            cert_file: s.cert.stringValue().to_string(),
            cert_password: s.cert_pwd.stringValue().to_string(),
        };
        let (cert_note, cert_err) = match a.strip_ca_chain() {
            Ok(true) => {
                s.cert.setStringValue(&ns(&a.cert_file));
                ("（已自动去掉证书里的 CA 链）".to_string(), false)
            }
            Ok(false) => (String::new(), false),
            // 证书暂时读不了（多半是证书密码还没填对）：其他内容照常保存
            Err(e) => (format!("；{e}"), true),
        };
        if a == Account::load() && cert_note.is_empty() && !cert_err {
            return;
        }
        let running = state::read(|s| s.ext.running);
        let (text, error) = match a.save() {
            Err(e) => (format!("保存失败：{e}"), true),
            Ok(()) if running => (format!("已保存，重新连接后生效{cert_note}"), cert_err),
            Ok(()) => (format!("已保存{cert_note}"), cert_err),
        };
        set_account_note(s, &text, error);
    });
    refresh();
}

pub fn settings_will_close() {
    with_settings(|s, _| {
        s.window.makeFirstResponder(None);
    });
    dispatch2::DispatchQueue::main().exec_async(exit_if_idle);
}

pub fn install_update() {
    send("install_update");
}

pub fn open_project() {
    if let Some(u) = NSURL::URLWithString(&ns(&updater::project_page())) {
        NSWorkspace::sharedWorkspace().openURL(&u);
    }
}

pub fn pref_changed() {
    with_settings(|s, _| {
        send(if s.auto_check.state() == NSControlStateValueOn { "auto_check 1" } else { "auto_check 0" });
    });
}

pub fn mode_changed() {
    with_settings(|s, _| send(if s.mode_seg.selectedSegment() == 0 { "mode 1" } else { "mode 0" }));
}

pub fn quit() {
    send("quit");
    UI.with(|u| {
        if let Some(u) = u.borrow().as_ref() {
            u.popover.close();
        }
    });
}

// ---------- 调试：把界面渲染成 PNG（仅 debug 构建） ----------

#[cfg(debug_assertions)]
fn save_png(v: &NSView, path: &str) {
    v.layoutSubtreeIfNeeded();
    if v.window().is_none() {
        v.setFrameSize(v.fittingSize());
        v.layoutSubtreeIfNeeded();
    }
    let rect = v.bounds();
    if let Some(rep) = v.bitmapImageRepForCachingDisplayInRect(rect) {
        v.cacheDisplayInRect_toBitmapImageRep(rect, &rep);
        if let Some(data) = unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new()) } {
            data.writeToFile_atomically(&ns(path), true);
        }
    }
}

#[cfg(debug_assertions)]
pub fn snapshot(dir: &str) {
    let pop_view = || UI.with(|u| u.borrow().as_ref().unwrap().popover.contentViewController().unwrap().view());
    let samples = [
        ("idle", Phase::Idle),
        ("connecting", Phase::Connecting("正在登录…".into())),
        ("connected", Phase::Connected(SystemTime::now() - std::time::Duration::from_secs(5025))),
        ("error", Phase::Error("证书无法解析：证书密码错误，或证书含 CA 链。到 设置 › 账户 重新选择一次证书即可自动处理".into())),
    ];
    // 示例内存数字取自实测：常驻进程约 11 MB，内核约 11 MB
    state::with(|s| {
        s.ext.mem_app = Some(11 * 1024 * 1024);
        s.ext.mem_kernel = Some(11_744_051);
    });
    for (name, phase) in samples {
        state::with(|s| s.phase = phase);
        refresh();
        save_png(&pop_view(), &format!("{dir}/popover-{name}.png"));
    }
    state::with(|s| s.phase = Phase::Idle);
    for (name, standalone) in [("standalone", true), ("split", false)] {
        state::with(|s| s.ext.standalone = standalone);
        open_settings(0);
        with_settings(|s, _| {
            save_png(&s.doc, &format!("{dir}/settings-{name}.png"));
            save_png(&s.window.contentView().unwrap(), &format!("{dir}/window-{name}.png"));
        });
    }
    state::with(|s| {
        s.update = Update::Available(state::Release {
            version: "v0.3.0".into(),
            size: 6_600_000,
            published: "2026-12-20".into(),
            notes: "- Apple 风格的新界面\n- 设置改完自动保存".into(),
            ..Default::default()
        })
    });
    open_settings(2);
    with_settings(|s, _| save_png(&s.window.contentView().unwrap(), &format!("{dir}/window-kernel.png")));
}

// ---------- 分流模式：发给 agent 的提示词 ----------

fn agent_prompt() -> Option<String> {
    let (when, rules) = crate::rules::load()?;
    Some(format!(
        "请修改我本机代理软件的分流配置（先确认我用的是哪个软件和它的配置文件，修改前备份）：\n\
         1. 新建出站 1036vpn：SOCKS5 {socks}，域名交给代理远程解析。\n\
         2. 把下面 {n} 条规则放在所有规则最前面，全部走 1036vpn（按该软件的语法转换）。\n\
         3. {server} 必须直连；如果开了 TUN，把它解析出的 IP 排除在 TUN 外。\n\
         4. 校验并重载配置，用 curl -x socks5h://{socks} -I http://{test} 测试，告诉我改了什么、如何回滚。\n\n\
         # 规则（{when} 读取自 VPN 服务器）\n{list}\n",
        socks = kernel::SOCKS,
        n = rules.len(),
        server = Account::server(),
        test = rules.iter().find_map(|r| r.strip_prefix("DOMAIN-SUFFIX,")).unwrap_or("<内网网址>"),
        list = rules.join("\n"),
    ))
}

pub fn copy_prompt() {
    let Some(text) = agent_prompt() else { return };
    let pb = NSPasteboard::generalPasteboard();
    pb.clearContents();
    unsafe { pb.setString_forType(&ns(&text), NSPasteboardTypeString) };
    send("copied");
}
