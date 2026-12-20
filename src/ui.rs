//! AppKit 界面：菜单栏图标 + 弹窗 + 设置窗口（账户 / 模式 / 内核）。

use crate::prefs::{self, Account};
use crate::state::{self, Phase, Update};
use crate::{kernel, updater, Target};
use objc2::rc::Retained;
use objc2::runtime::Sel;
use objc2::{sel, MainThreadMarker};
use objc2_app_kit::*;
use objc2_foundation::*;
use std::cell::RefCell;

struct Pop {
    icon: Retained<NSImageView>,
    title: Retained<NSTextField>,
    subtitle: Retained<NSTextField>,
    toggle: Retained<NSSwitch>,
    message: Retained<NSTextField>,
    info: Retained<NSStackView>,
    server: Retained<NSTextField>,
    update_btn: Retained<NSButton>,
}

struct Settings {
    window: Retained<NSWindow>,
    tabs: Retained<NSTabViewController>,
    server: Retained<NSTextField>,
    port: Retained<NSTextField>,
    username: Retained<NSTextField>,
    password: Retained<NSSecureTextField>,
    cert: Retained<NSTextField>,
    cert_pwd: Retained<NSSecureTextField>,
    account_status: Retained<NSTextField>,
    k_version: Retained<NSTextField>,
    k_status: Retained<NSTextField>,
    app_version: Retained<NSTextField>,
    u_box: Retained<NSStackView>,
    u_title: Retained<NSTextField>,
    u_notes: Retained<NSTextField>,
    progress: Retained<NSProgressIndicator>,
    check_btn: Retained<NSButton>,
    install_btn: Retained<NSButton>,
    auto_check: Retained<NSSwitch>,
    last_check: Retained<NSTextField>,
    pages: Vec<Retained<NSStackView>>,
    standalone: Retained<NSButton>,
    split: Retained<NSButton>,
    split_extra: Retained<NSStackView>,
    rules_hint: Retained<NSTextField>,
    prompt_scroll: Retained<NSScrollView>,
    prompt: Retained<NSTextView>,
    rules_status: Retained<NSTextField>,
    fetch_btn: Retained<NSButton>,
    copy_btn: Retained<NSButton>,
}

struct Ui {
    mtm: MainThreadMarker,
    target: Retained<Target>,
    item: Retained<NSStatusItem>,
    popover: Retained<NSPopover>,
    pop: Pop,
    settings: Option<Settings>,
}

thread_local! {
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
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

fn menu_button(mtm: MainThreadMarker, title: &str, target: &Target, action: Sel) -> Retained<NSButton> {
    let b = button(mtm, title, target, action);
    b.setBordered(false);
    b.setAlignment(NSTextAlignment::Left);
    b.setFont(Some(&NSFont::systemFontOfSize(13.0)));
    b.heightAnchor().constraintEqualToConstant(22.0).setActive(true);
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

fn input(mtm: MainThreadMarker, w: f64) -> Retained<NSTextField> {
    let f = NSTextField::textFieldWithString(&ns(""), mtm);
    width(&f, w);
    f
}

fn on_off(b: bool) -> NSControlStateValue {
    if b { NSControlStateValueOn } else { NSControlStateValueOff }
}

/// 设置页统一宽度与内边距
const PAGE_W: f64 = 520.0;
const PAGE_PAD: f64 = 20.0;
/// 卡片内容宽度（页宽 − 两侧页边距 − 两侧卡片内边距）
const CARD_INNER: f64 = PAGE_W - 2.0 * PAGE_PAD - 28.0;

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

/// 圆角分组卡片（系统设置风格）；separated 时行间加分隔线。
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
    let st = stack(mtm, &views, true, if separated { 9.0 } else { 6.0 });
    st.setEdgeInsets(NSEdgeInsets { top: 11.0, left: 14.0, bottom: 11.0, right: 14.0 });
    for v in &views {
        fill(&st, v, 28.0);
    }
    let bg = NSBox::new(mtm);
    bg.setBoxType(NSBoxType::Custom);
    bg.setTitlePosition(NSTitlePosition::NoTitle);
    bg.setCornerRadius(10.0);
    bg.setBorderWidth(1.0);
    bg.setBorderColor(&NSColor::separatorColor());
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

/// 卡片上方的小标题
fn section(mtm: MainThreadMarker, text: &str) -> Retained<NSTextField> {
    let l = label(mtm, text, 12.0, true);
    l.setFont(Some(&NSFont::boldSystemFontOfSize(12.0)));
    l
}

/// 卡片里的一行：左侧标题（固定宽度），右侧控件依次排列
fn form_row(mtm: MainThreadMarker, title: &str, views: &[&NSView]) -> Retained<NSStackView> {
    let t = label(mtm, title, 13.0, false);
    width(&t, 72.0);
    let mut all: Vec<&NSView> = vec![&t];
    all.extend_from_slice(views);
    let r = stack(mtm, &all, false, 8.0);
    r.heightAnchor().constraintGreaterThanOrEqualToConstant(24.0).setActive(true);
    r
}

/// 卡片里的一行：左侧标题，右侧内容靠右
fn value_row(mtm: MainThreadMarker, title: &str, views: &[&NSView]) -> Retained<NSStackView> {
    let t = label(mtm, title, 13.0, false);
    let sp = spacer(mtm);
    let mut all: Vec<&NSView> = vec![&t, &sp];
    all.extend_from_slice(views);
    let r = stack(mtm, &all, false, 8.0);
    r.heightAnchor().constraintGreaterThanOrEqualToConstant(24.0).setActive(true);
    r
}

fn page(mtm: MainThreadMarker, views: &[&NSView]) -> Retained<NSStackView> {
    let p = stack(mtm, views, true, 8.0);
    p.setEdgeInsets(NSEdgeInsets { top: PAGE_PAD, left: PAGE_PAD, bottom: PAGE_PAD, right: PAGE_PAD });
    width(&p, PAGE_W);
    for v in views {
        fill(&p, v, 2.0 * PAGE_PAD);
    }
    p
}

// ---------- 构建 ----------

pub fn setup(mtm: MainThreadMarker, target: Retained<Target>) {
    let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
    if let Some(b) = item.button(mtm) {
        unsafe {
            b.setTarget(Some(&target));
            b.setAction(Some(sel!(togglePopover:)));
        }
    }
    let (popover, pop) = build_popover(mtm, &target);
    UI.with(|u| {
        *u.borrow_mut() = Some(Ui { mtm, target, item, popover, pop, settings: None });
    });
    refresh();
}

fn build_popover(mtm: MainThreadMarker, t: &Target) -> (Retained<NSPopover>, Pop) {
    let icon = NSImageView::new(mtm);
    icon.setSymbolConfiguration(Some(&NSImageSymbolConfiguration::configurationWithPointSize_weight(
        22.0,
        unsafe { NSFontWeightRegular },
    )));
    width(&icon, 30.0);
    let title = bold(mtm, "1036VPN", 13.0);
    let subtitle = label(mtm, "", 11.0, true);
    let toggle = NSSwitch::new(mtm);
    unsafe {
        toggle.setTarget(Some(t));
        toggle.setAction(Some(sel!(toggleConnect:)));
    }
    let text = stack(mtm, &[&title, &subtitle], true, 1.0);
    let header = stack(mtm, &[&icon, &text, &spacer(mtm), &toggle], false, 10.0);

    let message = wrap(mtm, "", 11.5, 276.0);

    let row = |k: &str, v: &Retained<NSTextField>| {
        let key = label(mtm, k, 11.5, true);
        width(&key, 56.0);
        v.setSelectable(true);
        stack(mtm, &[&key, &**v], false, 6.0)
    };
    let server = label(mtm, "", 11.5, false);
    let socks = label(mtm, kernel::SOCKS, 11.5, false);
    let http = label(mtm, kernel::HTTP, 11.5, false);
    for l in [&server, &socks, &http] {
        l.setFont(NSFont::userFixedPitchFontOfSize(11.0).as_deref());
    }
    let info = stack(mtm, &[&row("服务器", &server), &row("SOCKS5", &socks), &row("HTTP", &http)], true, 3.0);

    let logs = menu_button(mtm, "查看日志", t, sel!(openLogs:));
    let settings = menu_button(mtm, "设置…", t, sel!(openSettings:));
    let update_btn = menu_button(mtm, "检查内核更新", t, sel!(openKernel:));
    let quit = menu_button(mtm, "退出（断开 VPN）", t, sel!(quit:));
    let sep1 = separator(mtm);
    let sep2 = separator(mtm);

    let root = stack(
        mtm,
        &[&header, &message, &info, &sep1, &logs, &settings, &update_btn, &sep2, &quit],
        true,
        8.0,
    );
    root.setEdgeInsets(NSEdgeInsets { top: 12.0, left: 12.0, bottom: 10.0, right: 12.0 });
    width(&root, 300.0);
    for v in [&*header as &NSView, &sep1, &sep2, &logs, &settings, &update_btn, &quit] {
        fill(&root, v, 24.0);
    }

    let vc = NSViewController::new(mtm);
    vc.setView(&root);
    let popover = NSPopover::new(mtm);
    popover.setBehavior(NSPopoverBehavior::Transient);
    popover.setContentViewController(Some(&vc));

    (popover, Pop { icon, title, subtitle, toggle, message, info, server, update_btn })
}

fn stretch(v: &NSView) {
    v.setContentHuggingPriority_forOrientation(1.0, NSLayoutConstraintOrientation::Horizontal);
    v.setContentCompressionResistancePriority_forOrientation(250.0, NSLayoutConstraintOrientation::Horizontal);
}

fn build_settings(mtm: MainThreadMarker, t: &Target) -> Settings {
    // ---- 账户 ----
    let server = NSTextField::textFieldWithString(&ns(""), mtm);
    server.setPlaceholderString(Some(&ns("vpn.example.com")));
    let port = input(mtm, 64.0);
    let username = NSTextField::textFieldWithString(&ns(""), mtm);
    let password = NSSecureTextField::new(mtm);
    let cert = label(mtm, "", 12.0, true);
    cert.setPlaceholderString(Some(&ns("未选择（服务器要求证书时必填）")));
    cert.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
    let cert_pwd = NSSecureTextField::new(mtm);
    for v in [&*server as &NSView, &username, &password, &cert, &cert_pwd] {
        stretch(v);
    }
    let account_card = card(
        mtm,
        &[
            &form_row(mtm, "服务器", &[&server, &label(mtm, "端口", 13.0, false), &port]),
            &form_row(mtm, "用户名", &[&username]),
            &form_row(mtm, "密码", &[&password]),
        ],
        true,
    );
    let cert_card = card(
        mtm,
        &[
            &form_row(mtm, "证书文件", &[&cert, &button(mtm, "选择…", t, sel!(chooseCert:))]),
            &form_row(mtm, "证书密码", &[&cert_pwd]),
        ],
        true,
    );
    let hint = wrap(
        mtm,
        "单位下发的 .p12 证书直接选即可，带 CA 链的会在保存时自动处理。账户和密码只保存在本机 \
         ~/Library/Application Support/1036VPN/config.toml（权限 600）。",
        11.0,
        PAGE_W - 2.0 * PAGE_PAD,
    );
    let account_status = label(mtm, "", 11.5, true);
    account_status.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    account_status.setContentCompressionResistancePriority_forOrientation(1.0, NSLayoutConstraintOrientation::Horizontal);
    let save_btn = button(mtm, "保存", t, sel!(saveAccount:));
    save_btn.setKeyEquivalent(&ns("\r"));
    let account_bottom = stack(mtm, &[&spacer(mtm), &account_status, &save_btn], false, 8.0);
    let account = page(
        mtm,
        &[&section(mtm, "VPN 账户"), &account_card, &section(mtm, "客户端证书"), &cert_card, &hint, &account_bottom],
    );
    account.setCustomSpacing_afterView(16.0, &account_card);
    account.setCustomSpacing_afterView(4.0, &cert_card);
    account.setCustomSpacing_afterView(14.0, &hint);

    // ---- 模式 ----
    let radio = |title: &str, action: Sel| {
        let r = unsafe { NSButton::radioButtonWithTitle_target_action(&ns(title), Some(t), Some(action), mtm) };
        r.setFont(Some(&NSFont::boldSystemFontOfSize(13.0)));
        r
    };
    let indent = |v: &NSView| {
        let s = stack(mtm, &[v], true, 0.0);
        s.setEdgeInsets(NSEdgeInsets { top: 0.0, left: 20.0, bottom: 0.0, right: 0.0 });
        s
    };
    let desc_w = CARD_INNER - 20.0;
    let standalone = radio("独立模式（推荐）", sel!(chooseStandalone:));
    let standalone_card = card(
        mtm,
        &[
            &standalone,
            &indent(&wrap(
                mtm,
                "由本 app 以 TUN 方式接管公司网段和内网域名，不需要其他代理软件配合。首次连接会请求一次管理员授权。\
                 与 SFM / Clash 等软件的 TUN 模式同时开启可能冲突。",
                11.5,
                desc_w,
            )),
        ],
        false,
    );
    let split = radio("分流模式", sel!(chooseSplit:));
    let rules_hint = wrap(mtm, "", 11.5, desc_w);
    rules_hint.setTextColor(Some(&NSColor::labelColor()));
    let scroll = NSTextView::scrollableTextView(mtm);
    let prompt: Retained<NSTextView> = scroll.documentView().unwrap().downcast().unwrap();
    prompt.setEditable(false);
    prompt.setSelectable(true);
    prompt.setFont(NSFont::userFixedPitchFontOfSize(10.5).as_deref());
    prompt.setTextContainerInset(NSSize::new(4.0, 6.0));
    scroll.setBorderType(NSBorderType::BezelBorder);
    width(&scroll, desc_w);
    scroll.heightAnchor().constraintEqualToConstant(170.0).setActive(true);
    let fetch_btn = button(mtm, "获取分流规则", t, sel!(fetchRules:));
    let copy_btn = button(mtm, "复制提示词", t, sel!(copyPrompt:));
    copy_btn.setKeyEquivalent(&ns("\r"));
    // 状态/报错单独一行、自动换行，不能把窗口撑宽
    let rules_status = wrap(mtm, "", 11.5, desc_w);
    let split_actions = stack(mtm, &[&copy_btn, &fetch_btn], false, 8.0);
    let split_extra = stack(mtm, &[&rules_hint, &scroll, &split_actions, &rules_status], true, 8.0);
    split_extra.setEdgeInsets(NSEdgeInsets { top: 4.0, left: 0.0, bottom: 0.0, right: 0.0 });
    let split_card = card(
        mtm,
        &[
            &split,
            &indent(&wrap(
                mtm,
                &format!(
                    "本机只提供 SOCKS5 {} / HTTP {}，由你的代理软件按规则分流。规则与独立模式相同，读取自 VPN 服务器。",
                    kernel::SOCKS,
                    kernel::HTTP
                ),
                11.5,
                desc_w,
            )),
            &indent(&split_extra),
        ],
        false,
    );
    let mode_note = label(mtm, "切换模式后，下次连接时生效。", 11.0, true);
    let mode_view = page(mtm, &[&section(mtm, "连接方式"), &standalone_card, &split_card, &mode_note]);
    mode_view.setCustomSpacing_afterView(10.0, &standalone_card);

    // ---- 内核 + 本 app 的更新 ----
    let k_version = label(mtm, "", 13.0, true);
    let k_status = label(mtm, "", 13.0, true);
    let kernel_card = card(
        mtm,
        &[
            &value_row(mtm, "名称", &[&label(mtm, "zju-connect", 13.0, true)]),
            &value_row(mtm, "版本", &[&k_version]),
            &value_row(mtm, "状态", &[&k_status]),
        ],
        true,
    );

    let app_version = label(mtm, "", 13.0, true);
    let check_btn = button(mtm, "检查更新", t, sel!(checkUpdate:));
    let u_title = bold(mtm, "", 13.0);
    let u_notes = wrap(mtm, "", 11.5, CARD_INNER);
    let progress = NSProgressIndicator::new(mtm);
    progress.setStyle(NSProgressIndicatorStyle::Bar);
    progress.setIndeterminate(false);
    progress.setMinValue(0.0);
    progress.setMaxValue(1.0);
    width(&progress, CARD_INNER);
    let install_btn = button(mtm, "下载并更新", t, sel!(installUpdate:));
    install_btn.setKeyEquivalent(&ns("\r"));
    let u_box = stack(mtm, &[&u_title, &u_notes, &progress, &install_btn], true, 6.0);
    let auto_check = NSSwitch::new(mtm);
    auto_check.setControlSize(NSControlSize::Small);
    unsafe {
        auto_check.setTarget(Some(t));
        auto_check.setAction(Some(sel!(prefChanged:)));
    }
    auto_check.setState(on_off(prefs::get_bool(prefs::AUTO_CHECK, true)));
    let last_check = label(mtm, "", 13.0, true);
    let repo = label(mtm, updater::project_page().trim_start_matches("https://"), 12.0, true);
    repo.setLineBreakMode(NSLineBreakMode::ByTruncatingMiddle);
    let app_card = card(
        mtm,
        &[
            &value_row(mtm, "当前版本", &[&app_version, &check_btn]),
            &u_box,
            &value_row(mtm, "自动检查更新", &[&auto_check]),
            &value_row(mtm, "上次检查", &[&last_check]),
            &value_row(mtm, "项目主页", &[&repo, &button(mtm, "查看项目", t, sel!(openProject:))]),
        ],
        true,
    );
    let kernel_view = page(
        mtm,
        &[&section(mtm, "VPN 内核"), &kernel_card, &section(mtm, "1036VPN"), &app_card],
    );
    kernel_view.setCustomSpacing_afterView(16.0, &kernel_card);

    // ---- 窗口：工具栏样式的标签页 ----
    let tabs = NSTabViewController::new(mtm);
    tabs.setTabStyle(NSTabViewControllerTabStyle::Toolbar);
    for (title, sym, view) in [
        ("账户", "person.crop.circle", &*account),
        ("模式", "point.3.connected.trianglepath.dotted", &*mode_view),
        ("内核", "cpu", &*kernel_view),
    ] {
        let vc = NSViewController::new(mtm);
        vc.setView(view);
        vc.setPreferredContentSize(view.fittingSize());
        let item = NSTabViewItem::tabViewItemWithViewController(&vc);
        item.setLabel(&ns(title));
        item.setImage(symbol(sym).as_deref());
        tabs.addTabViewItem(&item);
    }
    tabs.setCanPropagateSelectedChildViewControllerTitle(false);
    let window = NSWindow::windowWithContentViewController(&tabs);
    window.setTitle(&ns("1036VPN"));
    window.setStyleMask(NSWindowStyleMask::Titled | NSWindowStyleMask::Closable);
    unsafe { window.setReleasedWhenClosed(false) };

    Settings {
        window, tabs, server, port, username, password, cert, cert_pwd, account_status,
        k_version, k_status, app_version, u_box, u_title, u_notes, progress, check_btn, install_btn,
        auto_check, last_check,
        pages: vec![account.clone(), mode_view.clone(), kernel_view.clone()],
        standalone, split, split_extra, rules_hint, prompt_scroll: scroll, prompt, rules_status,
        fetch_btn, copy_btn,
    }
}

// ---------- 刷新 ----------

pub fn refresh() {
    let (phase, kver, update, rules_status) =
        state::read(|s| (s.phase.clone(), s.kernel_version.clone(), s.update.clone(), s.rules_status.clone()));
    UI.with(|u| {
        let u = u.borrow();
        let Some(u) = u.as_ref() else { return };
        let p = &u.pop;

        let (sym, title, sub, err) = match &phase {
            Phase::Idle => ("shield.slash", "未连接", "打开开关连接公司 VPN".to_string(), None),
            Phase::Connecting(step) => ("shield.lefthalf.filled", "连接中", step.clone(), None),
            Phase::Connected(t) => ("checkmark.shield", "已连接", format!(
                "{} · {} 连接",
                if kernel::running_standalone() { "独立模式" } else { "分流模式" },
                state::fmt_time(*t, false)
            ), None),
            Phase::Error(e) => ("exclamationmark.shield", "连接失败", "打开开关重试".to_string(), Some(e.clone())),
        };
        let red = err.is_some().then(NSColor::systemRedColor);
        if let Some(b) = u.item.button(u.mtm) {
            if let Some(img) = symbol(sym) {
                img.setTemplate(true);
                b.setImage(Some(&img));
            }
            b.setContentTintColor(red.as_deref());
        }
        p.icon.setImage(symbol(sym).as_deref());
        p.icon.setContentTintColor(Some(&*match &phase {
            Phase::Connected(_) => NSColor::systemGreenColor(),
            Phase::Error(_) => NSColor::systemRedColor(),
            Phase::Connecting(_) => NSColor::systemOrangeColor(),
            Phase::Idle => NSColor::secondaryLabelColor(),
        }));
        p.title.setStringValue(&ns(&format!("1036VPN · {title}")));
        p.subtitle.setStringValue(&ns(&sub));
        p.toggle.setState(on_off(matches!(phase, Phase::Connecting(_) | Phase::Connected(_))));
        p.message.setStringValue(&ns(err.as_deref().unwrap_or("")));
        p.message.setTextColor(Some(&NSColor::systemRedColor()));
        p.message.setHidden(err.is_none());
        p.info.setHidden(!matches!(phase, Phase::Connected(_)));
        p.server.setStringValue(&ns(&Account::server()));
        p.update_btn.setTitle(&ns(&match &update {
            Update::Available(r) => format!("新版本 {} 可用", r.version),
            Update::Working { .. } => "正在更新…".into(),
            _ => "内核与更新…".into(),
        }));
        p.update_btn.setContentTintColor(
            matches!(update, Update::Available(_)).then(NSColor::controlAccentColor).as_deref(),
        );

        if let Some(s) = &u.settings {
            refresh_mode_tab(s, &rules_status);
            refresh_kernel_tab(s, &kver, &update);
        }
    });
}

/// 页面放进标签视图后会被自动布局钉死成当前尺寸，fittingSize 不可靠；
/// 这里按可见子视图逐个累加高度。
fn page_size(st: &NSStackView) -> NSSize {
    let insets = st.edgeInsets();
    let views: Vec<_> = st.arrangedSubviews().iter().filter(|v| !v.isHidden()).collect();
    let h: f64 = views.iter().map(|v| v.fittingSize().height).sum::<f64>()
        + st.spacing() * (views.len().saturating_sub(1)) as f64
        + insets.top
        + insets.bottom;
    NSSize::new(st.frame().size.width.max(520.0), h.ceil())
}

/// 更新所有标签页的首选尺寸（切换标签时用），并把窗口调到当前页大小、顶边不动。
fn fit_window(s: &Settings) {
    let mtm = MainThreadMarker::from(&*s.window);
    let current = s.tabs.selectedTabViewItemIndex();
    let mut size = None;
    for (i, item) in s.tabs.tabViewItems().iter().enumerate() {
        let fit = page_size(&s.pages[i]);
        if let Some(vc) = item.viewController(mtm) {
            vc.setPreferredContentSize(fit);
        }
        if i as isize == current {
            size = Some(fit);
        }
    }
    let Some(size) = size else { return };
    let old = s.window.frame();
    let mut new = s.window.frameRectForContentRect(NSRect::new(old.origin, size));
    new.origin.y = old.origin.y + old.size.height - new.size.height;
    s.window.setFrame_display(new, true);
}

fn refresh_mode_tab(s: &Settings, rules_status: &str) {
    let standalone = kernel::standalone();
    s.standalone.setState(on_off(standalone));
    s.split.setState(on_off(!standalone));
    s.split_extra.setHidden(standalone);
    let rules = crate::rules::load();
    let fetching = crate::rules::is_fetching();
    match &rules {
        None => s.rules_hint.setStringValue(&ns(
            "还没有分流规则。点「获取分流规则」会用你的账户登录一次（约 10 秒）读取；已连接时会短暂断开再自动重连。",
        )),
        Some((when, list)) => s.rules_hint.setStringValue(&ns(&format!(
            "已获取 {} 条规则（{when}）。把下面的提示词发给你的 AI agent，让它修改代理软件的分流。",
            list.len()
        ))),
    }
    s.prompt_scroll.setHidden(rules.is_none());
    s.copy_btn.setHidden(rules.is_none());
    s.fetch_btn.setTitle(&ns(if rules.is_some() { "重新获取" } else { "获取分流规则" }));
    s.fetch_btn.setEnabled(!fetching);
    s.rules_status.setStringValue(&ns(rules_status));
    s.rules_status.setHidden(rules_status.is_empty());
    let text = agent_prompt().unwrap_or_default();
    if s.prompt.string().to_string() != text {
        s.prompt.setString(&ns(&text)); // 只在内容变化时设置，避免滚动位置被重置
    }
}

fn refresh_kernel_tab(s: &Settings, kver: &Option<String>, update: &Update) {
    s.k_version.setStringValue(&ns(kver.as_deref().unwrap_or("未安装")));
    let running = kernel::is_running();
    s.k_status.setStringValue(&ns(if running { "● 运行中" } else { "未运行" }));
    s.k_status.setTextColor(Some(&*if running { NSColor::systemGreenColor() } else { NSColor::secondaryLabelColor() }));

    let v = format!("v{}", updater::VERSION);
    let (version, title, notes, progress, can_install) = match update {
        Update::Idle => (v, String::new(), String::new(), None, false),
        Update::Checking => (format!("{v} · 正在检查…"), String::new(), String::new(), None, false),
        Update::UpToDate => (format!("{v} · 已是最新"), String::new(), String::new(), None, false),
        Update::Available(r) => {
            let body: Vec<&str> = r.notes.lines().filter(|l| !l.trim().is_empty()).take(6).collect();
            (
                v,
                format!("发现新版本 {}", r.version),
                format!("发布于 {} · {:.1} MB\n{}", r.published, r.size as f64 / 1e6, body.join("\n")),
                None,
                true,
            )
        }
        Update::Working { release, step, progress } => {
            (v, format!("正在更新到 {}", release.version), step.clone(), Some(*progress), false)
        }
        Update::Failed(e) => (v, "检查/更新失败".into(), e.clone(), None, false),
    };
    let working = matches!(update, Update::Working { .. });
    s.app_version.setStringValue(&ns(&version));
    s.u_box.setHidden(title.is_empty());
    s.u_title.setStringValue(&ns(&title));
    s.u_notes.setStringValue(&ns(&notes));
    s.u_notes.setHidden(notes.is_empty());
    s.progress.setHidden(progress.is_none());
    s.progress.setDoubleValue(progress.unwrap_or(0.0));
    s.install_btn.setHidden(!can_install);
    s.check_btn.setEnabled(!working && !matches!(update, Update::Checking));
    let last = prefs::get_i64(prefs::LAST_CHECK);
    s.last_check.setStringValue(&ns(&if last > 0 {
        let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(last as u64);
        state::fmt_time(t, true)
    } else {
        "尚未检查".into()
    }));
    fit_window(s);
}

// ---------- 动作 ----------

fn activate(mtm: MainThreadMarker) {
    #[allow(deprecated)]
    NSApplication::sharedApplication(mtm).activateIgnoringOtherApps(true);
}

pub fn toggle_popover() {
    UI.with(|u| {
        let u = u.borrow();
        let Some(u) = u.as_ref() else { return };
        if u.popover.isShown() {
            u.popover.close();
        } else if let Some(b) = u.item.button(u.mtm) {
            activate(u.mtm);
            u.popover.showRelativeToRect_ofView_preferredEdge(b.bounds(), &b, NSRectEdge::MinY);
        }
    });
}

pub fn toggle_connect() {
    match state::read(|s| s.phase.clone()) {
        Phase::Idle | Phase::Error(_) => kernel::connect(),
        _ => kernel::disconnect(),
    }
}

pub fn open_settings(tab: isize) {
    UI.with(|u| {
        let mut u = u.borrow_mut();
        let Some(u) = u.as_mut() else { return };
        u.popover.close();
        if u.settings.is_none() {
            u.settings = Some(build_settings(u.mtm, &u.target));
        }
        let s = u.settings.as_ref().unwrap();
        let a = Account::load();
        s.server.setStringValue(&ns(&a.server));
        s.port.setStringValue(&ns(&a.port.to_string()));
        s.username.setStringValue(&ns(&a.username));
        s.password.setStringValue(&ns(&a.password));
        s.cert.setStringValue(&ns(&a.cert_file));
        s.cert_pwd.setStringValue(&ns(&a.cert_password));
        s.account_status.setStringValue(&ns(""));
        s.tabs.setSelectedTabViewItemIndex(tab);
        fit_window(s);
        if !s.window.isVisible() {
            s.window.center();
        }
        s.window.makeKeyAndOrderFront(None);
        activate(u.mtm);
    });
    refresh();
}

pub fn open_kernel_tab() {
    open_settings(2);
    if matches!(state::read(|s| s.update.clone()), Update::Idle | Update::Failed(_)) {
        updater::check();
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
    with_settings(|s, mtm| {
        if let Some(p) = pick_file(mtm, "选择客户端证书（.p12 / .pfx）") {
            s.cert.setStringValue(&ns(&p));
        }
    });
}

pub fn save_account() {
    with_settings(|s, _| {
        let mut a = Account {
            server: s.server.stringValue().to_string(),
            port: s.port.stringValue().to_string().trim().parse().unwrap_or(443),
            username: s.username.stringValue().to_string(),
            password: s.password.stringValue().to_string(),
            cert_file: s.cert.stringValue().to_string(),
            cert_password: s.cert_pwd.stringValue().to_string(),
        };
        let cert_note = match a.strip_ca_chain() {
            Ok(true) => {
                s.cert.setStringValue(&ns(&a.cert_file));
                "（已自动去掉证书里的 CA 链）"
            }
            Ok(false) => "",
            Err(e) => {
                s.account_status.setStringValue(&ns(&e));
                return;
            }
        };
        let note = match a.save() {
            Err(e) => format!("保存失败：{e}"),
            Ok(()) if kernel::is_running() => format!("已保存，重新连接后生效{cert_note}"),
            Ok(()) => format!("已保存{cert_note}"),
        };
        s.account_status.setStringValue(&ns(&note));
    });
}

pub fn install_update() {
    if let Update::Available(r) = state::read(|s| s.update.clone()) {
        updater::install(r);
    }
}

pub fn open_project() {
    if let Some(u) = NSURL::URLWithString(&ns(&updater::project_page())) {
        NSWorkspace::sharedWorkspace().openURL(&u);
    }
}

pub fn pref_changed() {
    with_settings(|s, _| {
        prefs::set_bool(prefs::AUTO_CHECK, s.auto_check.state() == NSControlStateValueOn);
    });
    refresh();
}

pub fn set_mode(standalone: bool) {
    prefs::set_bool(prefs::STANDALONE, standalone);
    refresh();
}

pub fn quit() {
    kernel::stop_and_wait();
    kernel::clear_logs();
    terminate();
}

pub fn terminate() {
    UI.with(|u| {
        if let Some(u) = u.borrow().as_ref() {
            NSApplication::sharedApplication(u.mtm).terminate(None);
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
    use std::time::SystemTime;
    let pop_view = || UI.with(|u| u.borrow().as_ref().unwrap().popover.contentViewController().unwrap().view());
    let samples = [
        ("idle", Phase::Idle),
        ("connecting", Phase::Connecting("正在登录…".into())),
        ("connected", Phase::Connected(SystemTime::now())),
        ("error", Phase::Error("证书无法解析：证书密码错误，或证书含 CA 链。到 设置 › 账户 点「保存」会自动处理 CA 链".into())),
    ];
    for (name, phase) in samples {
        state::with(|s| s.phase = phase);
        refresh();
        save_png(&pop_view(), &format!("{dir}/popover-{name}.png"));
    }
    state::with(|s| s.phase = Phase::Idle);
    open_settings(0);
    UI.with(|u| {
        let u = u.borrow();
        let s = u.as_ref().unwrap().settings.as_ref().unwrap();
        save_png(&s.window.contentView().unwrap(), &format!("{dir}/settings-account.png"));
        s.tabs.setSelectedTabViewItemIndex(1);
    });
    let was = kernel::standalone();
    // 很长的报错也不能把窗口撑宽
    state::with(|s| s.rules_status = format!("读取失败：{}", kernel::friendly("2026/12/20 15:00:50 Decode certificate file error: pkcs12: expected exactly two safe bags in the PFX PDU")));
    for (name, standalone) in [("standalone", true), ("split", false)] {
        prefs::set_bool(prefs::STANDALONE, standalone);
        refresh();
        with_settings(|s, _| save_png(&s.window.contentView().unwrap(), &format!("{dir}/settings-mode-{name}.png")));
    }
    prefs::set_bool(prefs::STANDALONE, was);
    with_settings(|s, _| s.tabs.setSelectedTabViewItemIndex(2));
    state::with(|s| {
        s.update = Update::Available(state::Release {
            version: "v0.2.0".into(),
            size: 5_400_000,
            published: "2026-12-10".into(),
            notes: "- 内核升级到 zju-connect v1.3.2\n- 断线自动重连".into(),
            ..Default::default()
        })
    });
    refresh();
    with_settings(|s, _| save_png(&s.window.contentView().unwrap(), &format!("{dir}/settings-kernel.png")));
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
    state::with(|s| s.rules_status = "已复制到剪贴板".into());
}
