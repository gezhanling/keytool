# keytool

一个运行在 Windows 上的轻量级键盘重映射工具，用 Rust 编写。它把 `CapsLock` 改造成"双角色键"（轻敲是 `Esc`、组合是 `Ctrl`），并把 `Tab + h/j/k/l` 变成方向键，让双手不必离开键盘主键区。程序常驻系统托盘，不显示任何窗口。

## 功能特性

### 按键映射

| 操作 | 实际效果 |
| --- | --- |
| 单独轻敲 `CapsLock` | 发送 `Esc` |
| `CapsLock` + 其他键 | `CapsLock` 充当 `Ctrl`（例如 `CapsLock + C` = `Ctrl + C`） |
| `Alt + F1` | 触发真正的 `CapsLock` 大小写切换（用于偶尔确实需要大写锁定时） |
| `Tab + h` / `j` / `k` / `l` | 分别对应 `←` / `↓` / `↑` / `→` |
| 单独按下 `Tab` | 保持原样，仍是 `Tab` |
| `Tab` + 修饰键（`Ctrl` / `Alt` / `Shift` / `Win`） | 保留系统原始组合行为（如 `Ctrl + Tab` 切换标签页） |

> 设计初衷：编辑文字时 `Esc` 和方向键使用频繁，但它们在键盘右上角，手指需要大幅移动。把常用功能挪到 `CapsLock` 和主键区的 `h/j/k/l` 附近，可以显著减少移动。

### 托盘菜单

程序启动后在系统托盘显示图标，右键菜单提供：

- **开机自动启动**：勾选后写入注册表 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`，随 Windows 登录自动运行。
- **退出**：正常退出程序并移除托盘图标。

## 编译

需要 Rust 工具链（edition 2021）。本项目仅支持 Windows。

```bash
cargo build --release
```

生成的可执行文件位于 `target/release/keytool.exe`。

release 配置开启了 `lto` 与 `strip`，并采用 `panic = "abort"`，产物体积较小。程序使用 `windows_subsystem = "windows"`，运行时不会弹出控制台窗口。

编译期通过 `build.rs` 把 `assets/icon.png` 转换为 ICO 并嵌入 exe，作为程序资源图标；运行时托盘图标同样来自这张 PNG——全项目只有这一个图标源。

## 使用

直接双击 `target/release/keytool.exe` 即可运行（首次运行不弹出界面，只看托盘图标是否出现）。通过托盘菜单开启"开机自动启动"后可长期后台使用。

## 实现原理

- **键盘钩子**：通过 `SetWindowsHookExW` 安装低级键盘钩子（`WH_KEYBOARD_LL`）监听全局按键，用 `SendInput` 注入合成按键。
- **防止递归**：钩子回调会忽略带有 `LLKHF_INJECTED` 标记的事件，避免自己注入的按键再次触发自己。
- **组合判定**：`CapsLock` 按下时先吞掉事件，等松开或其他键到来时再判断是"单独使用"还是"作为修饰键"，从而决定发送 `Esc` 还是注入 `Ctrl`。
- **钩子看门狗**：Windows 从 7 起，低级钩子回调一旦超时（系统卡顿、休眠唤醒、锁屏等）会被系统**静默移除**，且没有 API 可以查询钩子是否还在。程序在独立高优先级线程上运行钩子，并在键盘空闲 3 秒时通过定时器（`WM_TIMER`）自动重装钩子、清理残留按键状态，解决"运行一阵后失效"的问题。
- **防卡键**：锁屏（`Win+L`）、`Ctrl+Alt+Del`、UAC 安全桌面等场景会丢失按键抬起事件，导致修饰键"卡住"。看门狗会释放此前注入的 `Ctrl`/`Tab`，并用 `GetAsyncKeyState` 读取系统真实按键状态作为兜底。
- **异常日志**：由于程序无控制台且 `panic = "abort"`，panic 信息会被追加写入 `%TEMP%\keytool-panic.log`，便于崩溃后排查。

## 项目结构

```
.
├── assets/icon.png   # 唯一图标源（托盘图标 + exe 资源图标）
├── build.rs          # 编译期把 PNG 转成 ICO 并嵌入 exe
├── Cargo.toml        # 项目元数据与依赖
└── src/main.rs       # 全部逻辑：钩子、按键映射、托盘、开机自启、看门狗
```

---

# keytool (English)

A lightweight keyboard remapping tool for Windows, written in Rust. It turns `CapsLock` into a dual-role key (tap for `Esc`, hold-and-combine for `Ctrl`) and maps `Tab + h/j/k/l` to arrow keys, so your hands never need to leave the home row. It lives in the system tray and shows no windows.

## Features

### Key mappings

| Action | Result |
| --- | --- |
| Tap `CapsLock` alone | Sends `Esc` |
| `CapsLock` + another key | `CapsLock` acts as `Ctrl` (e.g. `CapsLock + C` = `Ctrl + C`) |
| `Alt + F1` | Triggers the real `CapsLock` toggle (for the occasional need to actually lock capitals) |
| `Tab + h` / `j` / `k` / `l` | Maps to `←` / `↓` / `↑` / `→` respectively |
| Press `Tab` alone | Unchanged, still `Tab` |
| `Tab` + a modifier (`Ctrl` / `Alt` / `Shift` / `Win`) | Preserves the system's original combination (e.g. `Ctrl + Tab` switches tabs) |

> Design rationale: `Esc` and the arrow keys are used frequently when editing text, but they sit in the upper-right corner of the keyboard, requiring large finger movements. Moving common functions to `CapsLock` and the home-row `h/j/k/l` area greatly reduces that movement.

### Tray menu

After launch, the program shows an icon in the system tray. The right-click menu offers:

- **Run at startup**: when checked, writes to the registry `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` to run automatically at Windows login.
- **Quit**: exits the program cleanly and removes the tray icon.

## Building

Requires a Rust toolchain (edition 2021). Windows only.

```bash
cargo build --release
```

The resulting executable is at `target/release/keytool.exe`.

The release profile enables `lto` and `strip` and uses `panic = "abort"`, keeping the binary small. The program uses `windows_subsystem = "windows"`, so no console window appears at runtime.

At build time, `build.rs` converts `assets/icon.png` into an ICO and embeds it into the exe as the resource icon; the runtime tray icon comes from the same PNG — there is only one icon source in the whole project.

## Usage

Double-click `target/release/keytool.exe` to run (no window appears on first launch — just check whether the tray icon shows up). Enable "Run at startup" from the tray menu for long-term background use.

## How it works

- **Keyboard hook**: installs a low-level keyboard hook (`WH_KEYBOARD_LL`) via `SetWindowsHookExW` to listen to global keystrokes, and injects synthetic keystrokes with `SendInput`.
- **Recursion prevention**: the hook callback ignores events flagged `LLKHF_INJECTED`, so keystrokes injected by the program itself do not trigger it again.
- **Combination detection**: when `CapsLock` is pressed, the event is swallowed first; on release (or when another key arrives) it decides whether it was used alone or as a modifier, and sends `Esc` or injects `Ctrl` accordingly.
- **Hook watchdog**: since Windows 7, a low-level hook callback that times out (system lag, sleep/wake, screen lock, etc.) is **silently removed** by the system, and there is no API to query whether the hook is still present. The program runs the hook on a dedicated high-priority thread and uses a timer (`WM_TIMER`) to reinstall the hook and clear stale key state after 3 seconds of keyboard idle time, fixing the "stops working after a while" problem.
- **Stuck-key prevention**: scenarios such as screen lock (`Win+L`), `Ctrl+Alt+Del`, and the UAC secure desktop can drop key-up events, leaving modifiers "stuck". The watchdog releases previously injected `Ctrl`/`Tab` and uses `GetAsyncKeyState` to read the system's real key state as a fallback.
- **Crash logging**: because the program has no console and uses `panic = "abort"`, panic messages are appended to `%TEMP%\keytool-panic.log` for post-crash diagnosis.

## Project structure

```
.
├── assets/icon.png   # the only icon source (tray icon + exe resource icon)
├── build.rs          # converts PNG to ICO and embeds it at build time
├── Cargo.toml        # package metadata and dependencies
└── src/main.rs       # all logic: hook, key mapping, tray, autostart, watchdog
```
