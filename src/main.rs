#![windows_subsystem = "windows"]

//! keytool — 把 CapsLock 改造成双角色键:
//!   * 单独按下/轻敲 CapsLock  ->  发送 Esc
//!   * CapsLock 与其他键组合    ->  充当 Ctrl
//!   * Alt + F1                ->  触发真实 CapsLock 的切换功能
//! 托盘菜单提供“开机自动启动”开关与退出。

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem};
use tray_icon::{Icon, TrayIconBuilder, TrayIconEvent};
use winit::event::Event;
use winit::event_loop::{ControlFlow, EventLoop};

use windows_sys::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput,
    VK_CAPITAL, VK_CONTROL, VK_DOWN, VK_ESCAPE, VK_F1, VK_LEFT, VK_MENU, VK_RIGHT, VK_SHIFT,
    VK_TAB, VK_UP,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetMessageW, SetTimer, SetWindowsHookExW, UnhookWindowsHookEx,
    KBDLLHOOKSTRUCT, MSG, WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
    WM_TIMER,
};

// 低级别键盘钩子 flags 位
const LLKHF_INJECTED: u32 = 0x10; // 事件由 SendInput 等注入产生
const LLKHF_ALTDOWN: u32 = 0x20; // Alt 键处于按下状态

// 字母虚拟键码（用于 Tab + 方向键映射）
const VK_H: u16 = 0x48;
const VK_J: u16 = 0x4A;
const VK_K: u16 = 0x4B;
const VK_L: u16 = 0x4C;

// 左右修饰键虚拟键码（低级别键盘钩子下发的是左右区分的具体键码，而非通用键码）
const VK_LCONTROL: u16 = 0xA2;
const VK_RCONTROL: u16 = 0xA3;
const VK_LSHIFT: u16 = 0xA0;
const VK_RSHIFT: u16 = 0xA1;
const VK_LMENU: u16 = 0xA4;
const VK_RMENU: u16 = 0xA5;
const VK_LWIN: u16 = 0x5B;
const VK_RWIN: u16 = 0x5C;

// 全局按键状态
static CAPS_DOWN: AtomicBool = AtomicBool::new(false); // CapsLock 当前是否按住
static CAPS_AS_CTRL: AtomicBool = AtomicBool::new(false); // CapsLock 是否正作为 Ctrl 使用
static TAB_DOWN: AtomicBool = AtomicBool::new(false); // Tab 当前是否按住
static TAB_COMBINED: AtomicBool = AtomicBool::new(false); // Tab 是否与其他非修饰键组合使用过
static TAB_SWALLOWED: AtomicBool = AtomicBool::new(false); // 真实 Tab 是否已被本钩子吞掉（需自行管理其抬起）
static TAB_INJECTED: AtomicBool = AtomicBool::new(false); // 是否给系统补发过 Tab 按下（用于 Tab 先按、修饰键后按的场景）
static F1_SWALLOWED: AtomicBool = AtomicBool::new(false); // Alt+F1 的 F1 按下是否被吞掉（需吞掉对应抬起）
static HOOK_HANDLE: AtomicIsize = AtomicIsize::new(0);

/// 键盘空闲多久后重装钩子并清理按键状态。
/// Windows 7 起，低级钩子回调一旦超时（系统卡顿、休眠唤醒、锁屏等）就会被系统【静默移除】，
/// 程序仍在运行但再也收不到按键，表现为“运行一阵后功能失效”；且无 API 可查询钩子是否还在。
/// 因此在键盘空闲时定期重装。按住的键会自动重复，正常使用中不会触发空闲判定。
const HOOK_REFRESH_IDLE: Duration = Duration::from_secs(3);
const WATCHDOG_MS: u32 = 1000;

thread_local! {
    // 钩子线程最近一次收到键盘事件的时间（回调与看门狗都在钩子线程上运行）
    static LAST_EVENT: Cell<Instant> = Cell::new(Instant::now());
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    install_panic_log();
    let icon = make_icon()?;

    // 用户事件 () 表示“退出”，由菜单 handler 经 proxy 投递
    let event_loop = EventLoop::<()>::with_user_event().build()?;
    let proxy = event_loop.create_proxy();

    // 读取开机自启动状态用于初始勾选
    let autostart_state = Arc::new(AtomicBool::new(autostart_enabled()));

    let autostart_item = CheckMenuItem::with_id(
        MenuId::new("autostart"),
        "开机自动启动",
        true,
        autostart_state.load(Ordering::SeqCst),
        None,
    );
    let quit_item = MenuItem::with_id(MenuId::new("quit"), "退出", true, None);

    let menu = Menu::new();
    menu.append_items(&[&autostart_item, &quit_item])?;

    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("keytool")
        .with_icon(icon)
        .build()?;

    // 菜单事件通过全局 handler 处理（由消息循环驱动）。
    // 注意：muda 在派发菜单事件时已经持有菜单项的内部可变借用，
    // 因此 handler 内【不能再】调用 item.set_checked（会触发 RefCell 二次可变借用而 panic）。
    // muda 对 CheckMenuItem 已自动切换勾选状态，这里只需处理副作用（写注册表）并同步状态。
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| match event.id() {
        id if id == &MenuId::new("autostart") => {
            let enabled = autostart_state.load(Ordering::SeqCst);
            let new = !enabled;
            if set_autostart(new).is_ok() {
                autostart_state.store(new, Ordering::SeqCst);
            }
        }
        id if id == &MenuId::new("quit") => {
            // 不能在这里 std::process::exit：此时正处于 muda 的 WM_COMMAND 窗口过程中，
            // 退出时运行的线程局部析构会再次访问正被借用的菜单/托盘对象而 panic，
            // release 下 panic=abort 直接崩溃（WER 记录的 0xc0000409）。改为通知事件循环正常退出。
            let _ = proxy.send_event(());
        }
        _ => {}
    }));

    // 托盘鼠标事件不需要处理；不设 handler 时事件会堆积在无人接收的无界通道里，
    // 鼠标每次划过图标都会入队，长时间运行内存持续增长
    TrayIconEvent::set_event_handler(Some(|_| {}));

    // 键盘钩子放在独立线程运行，不受托盘/菜单等 UI 处理阻塞，降低回调超时被系统移除的概率
    std::thread::spawn(|| unsafe { hook_thread() });

    #[allow(deprecated)]
    let _ = event_loop.run(|event, elwt| {
        elwt.set_control_flow(ControlFlow::Wait);
        if let Event::UserEvent(()) = event {
            elwt.exit();
        }
    });

    // 正常退出时移除托盘图标，避免残留“幽灵图标”
    drop(tray);
    Ok(())
}

/// 把 panic 信息追加写入 %TEMP%\keytool-panic.log。
/// 程序是无控制台的 windows 子系统且 panic=abort，不记录的话崩溃后无从排查
fn install_panic_log() {
    std::panic::set_hook(Box::new(|info| {
        use std::io::Write;
        let path = std::env::temp_dir().join("keytool-panic.log");
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            let _ = writeln!(f, "[unix {secs}] {info}");
        }
    }));
}

/// 钩子线程：安装钩子并运行消息循环（低级钩子回调由本线程的消息循环驱动）
unsafe fn hook_thread() {
    // 提高优先级，系统繁忙时也能及时响应回调，避免超时
    SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
    install_hook();
    // 线程定时器（hwnd 为 0），WM_TIMER 直接出现在本线程消息队列中
    SetTimer(0, 0, WATCHDOG_MS, None);

    let mut msg: MSG = std::mem::zeroed();
    while GetMessageW(&mut msg, 0, 0, 0) > 0 {
        if msg.message == WM_TIMER {
            watchdog();
        }
    }
}

/// 卸载旧钩子（如果还在）并重新安装。
/// 必须先卸后装：若新旧钩子同时存在，同一按键会经 CallNextHookEx 被处理两次
unsafe fn install_hook() {
    let old = HOOK_HANDLE.swap(0, Ordering::SeqCst);
    if old != 0 {
        UnhookWindowsHookEx(old);
    }
    let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), 0, 0);
    HOOK_HANDLE.store(hook, Ordering::SeqCst);
}

/// 看门狗：键盘空闲时重装钩子，并清理可能残留的按键状态
unsafe fn watchdog() {
    if LAST_EVENT.with(|t| t.get().elapsed()) < HOOK_REFRESH_IDLE {
        return;
    }
    reset_state();
    install_hook();
    LAST_EVENT.with(|t| t.set(Instant::now()));
}

/// 清理按键状态。锁屏（Win+L）、Ctrl+Alt+Del、UAC 安全桌面、钩子被移除期间，
/// 按键抬起事件会丢失，使 CapsLock/Tab 一直被当作“按住”，之后所有组合键都会错乱
fn reset_state() {
    if CAPS_AS_CTRL.swap(false, Ordering::SeqCst) {
        send_key(VK_CONTROL, KEYEVENTF_KEYUP); // 释放之前注入的 Ctrl，避免 Ctrl 卡住
    }
    if TAB_INJECTED.swap(false, Ordering::SeqCst) {
        send_key(VK_TAB, KEYEVENTF_KEYUP);
    }
    CAPS_DOWN.store(false, Ordering::SeqCst);
    TAB_DOWN.store(false, Ordering::SeqCst);
    TAB_COMBINED.store(false, Ordering::SeqCst);
    TAB_SWALLOWED.store(false, Ordering::SeqCst);
    F1_SWALLOWED.store(false, Ordering::SeqCst);
}

/// 物理键当前是否按住（系统维护的真实状态，不会因丢失抬起事件而卡住）
fn key_pressed(vk: u16) -> bool {
    unsafe { (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 }
}

/// 是否有修饰键（Ctrl/Alt/Shift/Win）按住，或 CapsLock 按住（视为 Ctrl）
fn any_modifier() -> bool {
    key_pressed(VK_CONTROL)
        || key_pressed(VK_MENU)
        || key_pressed(VK_SHIFT)
        || key_pressed(VK_LWIN)
        || key_pressed(VK_RWIN)
        || CAPS_DOWN.load(Ordering::SeqCst)
}

/// 低级别键盘钩子回调
unsafe extern "system" fn keyboard_proc(
    code: i32,
    wparam: usize,
    lparam: isize,
) -> isize {
    let next = || -> isize {
        CallNextHookEx(HOOK_HANDLE.load(Ordering::SeqCst), code, wparam, lparam)
    };

    if code < 0 {
        return next();
    }

    LAST_EVENT.with(|t| t.set(Instant::now()));

    let kbd = *(lparam as *const KBDLLHOOKSTRUCT);

    // 忽略由我们自己在 SendInput 中注入的事件，防止递归
    if (kbd.flags & LLKHF_INJECTED) != 0 {
        return next();
    }

    let vk = kbd.vkCode as u16;
    let is_down = wparam == WM_KEYDOWN as usize || wparam == WM_SYSKEYDOWN as usize;
    let is_up = wparam == WM_KEYUP as usize || wparam == WM_SYSKEYUP as usize;
    let alt_down = (kbd.flags & LLKHF_ALTDOWN) != 0;

    // 修饰键（左/右 Ctrl / Alt / Shift / Win）
    let is_modifier = matches!(
        vk,
        VK_LCONTROL | VK_RCONTROL | VK_LMENU | VK_RMENU | VK_LSHIFT | VK_RSHIFT | VK_LWIN | VK_RWIN
    );

    if is_down {
        let any_mod = any_modifier();

        // Alt+F1 -> 触发真实 CapsLock 切换
        if vk == VK_F1 && alt_down {
            send_key(VK_CAPITAL, 0);
            send_key(VK_CAPITAL, KEYEVENTF_KEYUP);
            F1_SWALLOWED.store(true, Ordering::SeqCst);
            return 1; // 吞掉 Alt+F1
        }

        // CapsLock 按下: 暂不发键，等待判断是单独使用还是组合使用
        if vk == VK_CAPITAL {
            CAPS_DOWN.store(true, Ordering::SeqCst);
            CAPS_AS_CTRL.store(false, Ordering::SeqCst);
            return 1; // 阻止系统切换大小写
        }

        // Tab 按下: 若已有修饰键按住，则保留原始 Tab+修饰 行为（放行 Tab）；
        // 否则先吞掉，等待后续判断是单独使用还是与字母组合。
        if vk == VK_TAB {
            TAB_DOWN.store(true, Ordering::SeqCst);
            // CapsLock 按住时 Tab 应作为 Ctrl+Tab：先补发 Ctrl 按下，再按修饰组合放行 Tab
            if CAPS_DOWN.load(Ordering::SeqCst) && !CAPS_AS_CTRL.load(Ordering::SeqCst) {
                CAPS_AS_CTRL.store(true, Ordering::SeqCst);
                send_key(VK_CONTROL, 0);
            }
            if any_mod {
                TAB_SWALLOWED.store(false, Ordering::SeqCst);
                TAB_COMBINED.store(false, Ordering::SeqCst);
                return next(); // 放行 Tab，保留原始 Tab+修饰 功能
            }
            TAB_SWALLOWED.store(true, Ordering::SeqCst);
            TAB_COMBINED.store(false, Ordering::SeqCst);
            return 1; // 阻止系统 Tab，等待判断
        }

        // 修饰键本身: 若 Tab 已被吞且随后才按下修饰键，给系统补发 Tab 按下，
        // 使系统收到完整的 Tab+修饰 组合（原始功能不变）。然后放行修饰键。
        if is_modifier {
            // Tab 已与 h/j/k/l 组合过时不再补发，否则会凭空多出一次 Tab
            if TAB_DOWN.load(Ordering::SeqCst)
                && TAB_SWALLOWED.load(Ordering::SeqCst)
                && !TAB_COMBINED.load(Ordering::SeqCst)
            {
                send_key(VK_TAB, 0);
                TAB_SWALLOWED.store(false, Ordering::SeqCst);
                TAB_INJECTED.store(true, Ordering::SeqCst);
            }
            return next();
        }

        // 其它键 + CapsLock 按住 -> CapsLock 作为 Ctrl
        if CAPS_DOWN.load(Ordering::SeqCst) && !CAPS_AS_CTRL.load(Ordering::SeqCst) {
            CAPS_AS_CTRL.store(true, Ordering::SeqCst);
            send_key(VK_CONTROL, 0); // 注入 Ctrl 按下（会被本钩子忽略）
        } else if TAB_DOWN.load(Ordering::SeqCst) {
            // Tab 组合: 若处于 Tab+修饰 组合，放行所有其它键保留原始行为；
            // 否则 h/l/j/k -> 方向键，并标记已组合（松开时不再发送 Tab）。
            if any_mod {
                return next();
            }
            TAB_COMBINED.store(true, Ordering::SeqCst);
            let arrow = match vk {
                VK_H => Some(VK_LEFT),
                VK_K => Some(VK_UP),
                VK_L => Some(VK_RIGHT),
                VK_J => Some(VK_DOWN),
                _ => None,
            };
            if let Some(v) = arrow {
                send_key(v, 0);
                send_key(v, KEYEVENTF_KEYUP);
                return 1; // 吞掉 h/l/j/k，不让其作为字符输入
            }
            // 其它键: 原样放行（不发送 Tab）
        }
        return next();
    }

    if is_up {
        let any_mod = any_modifier();

        // 吞掉 Alt+F1 的抬起，避免残留组合。
        // 不能以抬起时 Alt 是否按住判断：先松 Alt 再松 F1 时会把孤立的 F1 抬起漏给系统
        if vk == VK_F1 && F1_SWALLOWED.swap(false, Ordering::SeqCst) {
            return 1;
        }

        if vk == VK_CAPITAL {
            if !CAPS_DOWN.load(Ordering::SeqCst) {
                // 按下发生在状态被清理之前（看门狗重置），这次抬起不再发 Esc
            } else if CAPS_AS_CTRL.load(Ordering::SeqCst) {
                send_key(VK_CONTROL, KEYEVENTF_KEYUP);
            } else {
                // 单独使用 CapsLock -> 发送 Esc
                send_key(VK_ESCAPE, 0);
                send_key(VK_ESCAPE, KEYEVENTF_KEYUP);
            }
            CAPS_DOWN.store(false, Ordering::SeqCst);
            CAPS_AS_CTRL.store(false, Ordering::SeqCst);
            return 1;
        }

        if vk == VK_TAB {
            if TAB_INJECTED.load(Ordering::SeqCst) {
                // 之前给系统补发过 Tab 按下，这里补发抬起
                send_key(VK_TAB, KEYEVENTF_KEYUP);
                TAB_INJECTED.store(false, Ordering::SeqCst);
            } else if !TAB_SWALLOWED.load(Ordering::SeqCst) {
                // Tab 原本就放行给系统（修饰键先按住的情况），抬起也放行
                TAB_DOWN.store(false, Ordering::SeqCst);
                TAB_SWALLOWED.store(false, Ordering::SeqCst);
                TAB_COMBINED.store(false, Ordering::SeqCst);
                return next();
            } else if !TAB_COMBINED.load(Ordering::SeqCst) {
                // 单独使用 Tab -> 发送 Tab
                send_key(VK_TAB, 0);
                send_key(VK_TAB, KEYEVENTF_KEYUP);
            }
            TAB_DOWN.store(false, Ordering::SeqCst);
            TAB_SWALLOWED.store(false, Ordering::SeqCst);
            TAB_COMBINED.store(false, Ordering::SeqCst);
            return 1; // 阻止系统 Tab
        }

        // 吞掉 Tab+字母 组合键（h/l/j/k，且非修饰组合）的抬起，避免残留
        if TAB_DOWN.load(Ordering::SeqCst)
            && !any_mod
            && matches!(vk, VK_H | VK_K | VK_L | VK_J)
        {
            return 1;
        }
        return next();
    }

    next()
}

/// 通过 SendInput 发送一个按键（按下或抬起）
fn send_key(vk: u16, flags: u32) {
    unsafe {
        let mut input = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        SendInput(1, &mut input as *mut _, std::mem::size_of::<INPUT>() as i32);
    }
}

/// 加载按键样式的托盘图标。
///
/// 图标在编译期以字节形式内嵌（`assets/icon.png`），运行时解码为 RGBA。
/// 与编译期嵌入 exe 的资源图标（`build.rs` 由同一张 `icon.png` 生成）使用同一套视觉。
fn make_icon() -> Result<Icon, Box<dyn std::error::Error>> {
    const ICON_PNG: &[u8] = include_bytes!("../assets/icon.png");
    let img = image::load_from_memory(ICON_PNG)?.to_rgba8();
    let (w, h) = img.dimensions();
    let icon = Icon::from_rgba(img.into_raw(), w, h).map_err(|e| e.to_string())?;
    Ok(icon)
}

/// 是否已配置开机自启动
fn autostart_enabled() -> bool {
    use winreg::enums::*;
    let hkcu = winreg::RegKey::predef(HKEY_CURRENT_USER);
    if let Ok(key) = hkcu.open_subkey_with_flags(
        r"Software\Microsoft\Windows\CurrentVersion\Run",
        KEY_READ,
    ) {
        if let Ok(val) = key.get_value::<String, _>("keytool") {
            return !val.is_empty();
        }
    }
    false
}

/// 开关开机自启动（写入/删除 HKCU\...\Run）
fn set_autostart(enabled: bool) -> std::io::Result<()> {
    use winreg::enums::*;
    let hkcu = winreg::RegKey::predef(HKEY_CURRENT_USER);
    let key = hkcu.open_subkey_with_flags(
        r"Software\Microsoft\Windows\CurrentVersion\Run",
        KEY_SET_VALUE,
    )?;
    if enabled {
        let exe = std::env::current_exe()?;
        let path = format!("\"{}\"", exe.to_string_lossy());
        key.set_value("keytool", &path)?;
    } else {
        let _ = key.delete_value("keytool");
    }
    Ok(())
}
