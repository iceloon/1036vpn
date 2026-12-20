mod ipc;
mod kernel;
mod prefs;
mod rules;
mod state;
mod tray;
mod ui;
mod updater;

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol};
use objc2::{define_class, msg_send, sel, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSMenu, NSMenuItem};
use objc2_foundation::NSString;

define_class!(
    /// 所有按钮/开关的 target-action 接收者。
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "VPN1036Target"]
    pub struct Target;

    unsafe impl NSObjectProtocol for Target {}

    impl Target {
        #[unsafe(method(togglePopover:))]
        fn toggle_popover(&self, _s: Option<&AnyObject>) { tray::clicked(); }
        #[unsafe(method(toggleConnect:))]
        fn toggle_connect(&self, _s: Option<&AnyObject>) { ui::toggle_connect(); }
        #[unsafe(method(openSettings:))]
        fn open_settings(&self, _s: Option<&AnyObject>) { ui::open_settings(0); }
        #[unsafe(method(openKernel:))]
        fn open_kernel(&self, _s: Option<&AnyObject>) { ui::open_kernel_section(); }
        #[unsafe(method(openLogs:))]
        fn open_logs(&self, _s: Option<&AnyObject>) { kernel::open_log(); }
        #[unsafe(method(quit:))]
        fn quit(&self, _s: Option<&AnyObject>) { ui::quit(); }
        #[unsafe(method(chooseCert:))]
        fn choose_cert(&self, _s: Option<&AnyObject>) { ui::choose_cert(); }
        #[unsafe(method(modeChanged:))]
        fn mode_changed(&self, _s: Option<&AnyObject>) { ui::mode_changed(); }
        #[unsafe(method(copySocks:))]
        fn copy_socks(&self, _s: Option<&AnyObject>) { ui::copy_proxy(true); }
        #[unsafe(method(copyHttp:))]
        fn copy_http(&self, _s: Option<&AnyObject>) { ui::copy_proxy(false); }
        #[unsafe(method(popoverClosed:))]
        fn popover_closed(&self, _s: Option<&AnyObject>) { ui::popover_closed(); }
        #[unsafe(method(tick:))]
        fn tick(&self, _s: Option<&AnyObject>) { ui::tick(); }
        #[unsafe(method(settingsWillClose:))]
        fn settings_will_close(&self, _s: Option<&AnyObject>) { ui::settings_will_close(); }
        #[unsafe(method(saveAccount:))]
        fn save_account(&self, _s: Option<&AnyObject>) { ui::save_account(); }
        #[unsafe(method(checkUpdate:))]
        fn check_update(&self, _s: Option<&AnyObject>) { ui::check_update(); }
        #[unsafe(method(installUpdate:))]
        fn install_update(&self, _s: Option<&AnyObject>) { ui::install_update(); }
        #[unsafe(method(openProject:))]
        fn open_project(&self, _s: Option<&AnyObject>) { ui::open_project(); }
        #[unsafe(method(fetchRules:))]
        fn fetch_rules(&self, _s: Option<&AnyObject>) { ui::fetch_rules(); }
        #[unsafe(method(copyPrompt:))]
        fn copy_prompt(&self, _s: Option<&AnyObject>) { ui::copy_prompt(); }
        #[unsafe(method(prefChanged:))]
        fn pref_changed(&self, _s: Option<&AnyObject>) { ui::pref_changed(); }
    }
);

impl Target {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        unsafe { msg_send![Self::alloc(mtm), init] }
    }
}

/// 无 Dock 图标的 app 也需要「编辑」菜单，文本框里 ⌘C/⌘V 才能用。
fn install_edit_menu(app: &NSApplication, mtm: MainThreadMarker) {
    let item = |title: &str, action, key: &str| unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(title),
            Some(action),
            &NSString::from_str(key),
        )
    };
    let edit = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str("编辑"));
    edit.addItem(&item("撤销", sel!(undo:), "z"));
    edit.addItem(&item("剪切", sel!(cut:), "x"));
    edit.addItem(&item("拷贝", sel!(copy:), "c"));
    edit.addItem(&item("粘贴", sel!(paste:), "v"));
    edit.addItem(&item("全选", sel!(selectAll:), "a"));
    let edit_item = NSMenuItem::new(mtm);
    edit_item.setSubmenu(Some(&edit));
    let main = NSMenu::new(mtm);
    main.addItem(&NSMenuItem::new(mtm)); // 第一个位置是 app 菜单
    main.addItem(&edit_item);
    app.setMainMenu(Some(&main));
}

fn main() {
    let mtm = MainThreadMarker::new().expect("must run on main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

    // 界面进程：由常驻进程在点图标/开设置时启动，界面关掉就退出
    if std::env::args().any(|a| a == "--ui") {
        install_edit_menu(&app, mtm);
        ui::run_helper(mtm, Target::new(mtm));
        app.run();
        return;
    }

    #[cfg(debug_assertions)]
    if std::env::args().any(|a| a == "--fetch-rules") {
        rules::self_test();
        return;
    }
    #[cfg(debug_assertions)]
    if let Some(dir) = std::env::args().skip_while(|a| a != "--snapshot").nth(1) {
        ui::setup(mtm, Target::new(mtm));
        ui::snapshot(&dir);
        return;
    }
    // 调试工具（--exercise 等）不能清理「残留」内核：那可能是正在运行的正式 app 的连接
    let debug_tool = std::env::args().any(|a| a.starts_with("--"));
    if !debug_tool {
        kernel::cleanup_stale();
    }
    kernel::ensure_installed();
    tray::setup(mtm, Target::new(mtm));
    kernel::refresh_versions();
    updater::start_auto_check();

    #[cfg(debug_assertions)]
    if std::env::args().any(|a| a == "--test-reconnect") {
        kernel::self_test_reconnect();
        return;
    }
    #[cfg(debug_assertions)]
    if std::env::args().any(|a| a == "--exercise") {
        tray::debug::exercise();
    }

    app.run();
}
