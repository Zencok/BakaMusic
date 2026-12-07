#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod payload;
#[cfg(target_os = "windows")]
mod windows_integration;

use std::path::PathBuf;

#[cfg(target_os = "windows")]
use serde::Deserialize;
#[cfg(target_os = "windows")]
use serde_json::json;
#[cfg(target_os = "windows")]
use std::thread;
#[cfg(target_os = "windows")]
use tao::{
    dpi::LogicalSize,
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
    window::WindowBuilder,
};
#[cfg(target_os = "windows")]
use wry::WebViewBuilder;

#[cfg(target_os = "windows")]
const UI_HTML: &str = include_str!("ui.html");
#[cfg(target_os = "windows")]
const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(target_os = "windows")]
#[derive(Debug)]
enum UserEvent {
    EvalJs(String),
    DragWindow,
    MinimizeWindow,
    ResizeWindow(f64),
    CloseWindow,
}

#[cfg(target_os = "windows")]
#[derive(Debug, Deserialize)]
#[serde(tag = "cmd", rename_all = "camelCase")]
enum IpcCommand {
    Ready,
    Drag,
    Minimize,
    Close,
    Resize {
        height: f64,
    },
    Browse {
        current: String,
    },
    Install {
        #[serde(rename = "installDir")]
        install_dir: String,
        #[serde(rename = "createDesktopShortcut")]
        create_desktop_shortcut: bool,
        #[serde(rename = "registerProtocol")]
        register_protocol: bool,
    },
    Uninstall {
        #[serde(rename = "purgeData")]
        purge_data: bool,
    },
    Finish {
        launch: bool,
        #[serde(rename = "installDir")]
        install_dir: String,
    },
}

fn run_pack_cli(args: &[String]) -> Result<(), String> {
    if args.len() < 4 {
        return Err("Usage: baka-installer --pack <source_dir> <output_exe> [zstd_level]".into());
    }
    let source_dir = PathBuf::from(&args[2]);
    let output_exe = PathBuf::from(&args[3]);
    let level: i32 = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(14);
    let stub = std::env::current_exe().map_err(|e| e.to_string())?;
    let footer = payload::pack_installer(&stub, &source_dir, &output_exe, level)?;
    let total_size = std::fs::metadata(&output_exe).map(|m| m.len()).unwrap_or(0);
    println!(
        "[baka-installer] Packed {} files ({:.2} MiB raw -> {:.2} MiB installer) into {}",
        footer.file_count,
        footer.uncompressed_bytes as f64 / (1024.0 * 1024.0),
        total_size as f64 / (1024.0 * 1024.0),
        output_exe.display()
    );
    Ok(())
}

#[cfg(target_os = "windows")]
fn run_quiet_uninstall(install_dir: &PathBuf) {
    windows_integration::stop_running_instances();
    if let Some(p) = windows_integration::desktop_shortcut_path() {
        let _ = std::fs::remove_file(p);
    }
    if let Some(p) = windows_integration::start_menu_shortcut_path() {
        let _ = std::fs::remove_file(p);
    }
    windows_integration::unregister_system_entries();
    windows_integration::schedule_self_cleanup(install_dir);
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--pack") {
        if let Err(err) = run_pack_cli(&args) {
            eprintln!("[baka-installer] Error: {err}");
            std::process::exit(1);
        }
        return;
    }

    #[cfg(target_os = "windows")]
    run_windows_gui(&args);

    #[cfg(not(target_os = "windows"))]
    {
        eprintln!("baka-installer GUI is Windows-only; macOS uses .dmg and Linux uses .AppImage/.deb.");
    }
}

#[cfg(target_os = "windows")]
fn run_windows_gui(args: &[String]) {
    let is_uninstall = args.iter().any(|a| a == "--uninstall");
    let is_quiet = args.iter().any(|a| a == "--quiet");
    let exe_path = std::env::current_exe().unwrap_or_default();
    let uninstall_dir = exe_path
        .parent()
        .map(PathBuf::from)
        .unwrap_or_else(windows_integration::default_install_dir);

    if is_uninstall && is_quiet {
        run_quiet_uninstall(&uninstall_dir);
        return;
    }

    let footer = if is_uninstall {
        None
    } else {
        payload::read_footer(&exe_path).ok().flatten()
    };

    let required_mb = footer
        .map(|f| ((f.uncompressed_bytes / (1024 * 1024)) + 16) as u64)
        .unwrap_or(125);
    let default_dir = windows_integration::default_install_dir()
        .to_string_lossy()
        .into_owned();

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    let window = WindowBuilder::new()
        .with_title("BakaMusic Setup")
        .with_inner_size(LogicalSize::new(540.0, 456.0))
        .with_resizable(false)
        .with_decorations(false)
        .with_transparent(false)
        .build(&event_loop)
        .expect("failed to create installer window");

    // Center window on primary monitor
    if let Some(monitor) = window.current_monitor() {
        let mon_size = monitor.size();
        let mon_pos = monitor.position();
        let win_size = window.outer_size();
        let x = mon_pos.x + ((mon_size.width as i32 - win_size.width as i32) / 2);
        let y = mon_pos.y + ((mon_size.height as i32 - win_size.height as i32) / 2);
        window.set_outer_position(tao::dpi::PhysicalPosition::new(x, y));
    }
    windows_integration::apply_modern_window_style(&window);

    let proxy_ipc = proxy.clone();
    let exe_for_ipc = exe_path.clone();
    let uninstall_dir_ipc = uninstall_dir.clone();
    let default_dir_ipc = default_dir.clone();

    let webview = WebViewBuilder::new()
        .with_background_color((18, 22, 34, 255))
        .with_html(UI_HTML)
        .with_ipc_handler(move |req| {
            let Ok(cmd) = serde_json::from_str::<IpcCommand>(req.body()) else {
                return;
            };
            match cmd {
                IpcCommand::Ready => {
                    let init = json!({
                        "mode": if is_uninstall { "uninstall" } else { "install" },
                        "version": APP_VERSION,
                        "defaultDir": default_dir_ipc,
                        "requiredMb": required_mb,
                    });
                    let _ = proxy_ipc.send_event(UserEvent::EvalJs(format!(
                        "window.__initInstaller({init});"
                    )));
                }
                IpcCommand::Drag => {
                    let _ = proxy_ipc.send_event(UserEvent::DragWindow);
                }
                IpcCommand::Minimize => {
                    let _ = proxy_ipc.send_event(UserEvent::MinimizeWindow);
                }
                IpcCommand::Close => {
                    let _ = proxy_ipc.send_event(UserEvent::CloseWindow);
                }
                IpcCommand::Resize { height } => {
                    let _ = proxy_ipc.send_event(UserEvent::ResizeWindow(height));
                }
                IpcCommand::Browse { current } => {
                    let p = proxy_ipc.clone();
                    thread::spawn(move || {
                        let mut dlg = rfd::FileDialog::new().set_title("选择 BakaMusic 安装目录");
                        let cur = PathBuf::from(&current);
                        if cur.is_dir() {
                            dlg = dlg.set_directory(cur);
                        } else if let Some(parent) = cur.parent() {
                            if parent.is_dir() {
                                dlg = dlg.set_directory(parent);
                            }
                        }
                        if let Some(picked) = dlg.pick_folder() {
                            let final_path = if picked
                                .file_name()
                                .and_then(|n| n.to_str())
                                .map(|n| n.eq_ignore_ascii_case("BakaMusic"))
                                .unwrap_or(false)
                            {
                                picked
                            } else {
                                picked.join("BakaMusic")
                            };
                            let val = serde_json::to_string(&final_path.to_string_lossy().as_ref())
                                .unwrap_or_default();
                            let _ = p.send_event(UserEvent::EvalJs(format!("window.__setDir({val});")));
                        }
                    });
                }
                IpcCommand::Install {
                    install_dir,
                    create_desktop_shortcut,
                    register_protocol,
                } => {
                    let p = proxy_ipc.clone();
                    let exe = exe_for_ipc.clone();
                    let target = if install_dir.trim().is_empty() {
                        windows_integration::default_install_dir()
                    } else {
                        PathBuf::from(install_dir.trim())
                    };
                    thread::spawn(move || {
                        let send_prog = |pct: f64, stage: &str, detail: &str| {
                            let s = serde_json::to_string(stage).unwrap_or_default();
                            let d = serde_json::to_string(detail).unwrap_or_default();
                            let _ = p.send_event(UserEvent::EvalJs(format!(
                                "window.__setProgress({pct:.1}, {s}, {d});"
                            )));
                        };

                        let Some(f) = footer else {
                            let msg = serde_json::to_string(
                                "安装包未包含内嵌程序数据（请使用 npm run build 生成完整安装包）",
                            )
                            .unwrap_or_default();
                            let _ = p.send_event(UserEvent::EvalJs(format!("window.__setError({msg});")));
                            return;
                        };

                        send_prog(4.0, "正在停止旧进程…", "确保文件可安全更新");
                        windows_integration::stop_running_instances();

                        send_prog(8.0, "正在解压核心程序…", "准备写入安装目录");
                        if let Err(err) = payload::extract_payload(
                            &exe,
                            &f,
                            &target,
                            |done_bytes, total_bytes, done_files, total_files, file_name| {
                                let ratio = if total_bytes > 0 {
                                    (done_bytes as f64 / total_bytes as f64).min(1.0)
                                } else {
                                    (done_files as f64 / total_files.max(1) as f64).min(1.0)
                                };
                                let pct = 8.0 + ratio * 76.0;
                                send_prog(
                                    pct,
                                    "正在解压核心程序…",
                                    &format!("({done_files}/{total_files}) {file_name}"),
                                );
                            },
                        ) {
                            let msg = serde_json::to_string(&err).unwrap_or_default();
                            let _ = p.send_event(UserEvent::EvalJs(format!("window.__setError({msg});")));
                            return;
                        }

                        send_prog(88.0, "正在写入卸载程序…", "uninstall.exe");
                        let uninst_path = target.join("uninstall.exe");
                        if let Err(err) = payload::write_clean_uninstaller(&exe, &f, &uninst_path) {
                            let msg = serde_json::to_string(&err).unwrap_or_default();
                            let _ = p.send_event(UserEvent::EvalJs(format!("window.__setError({msg});")));
                            return;
                        }

                        send_prog(92.0, "正在创建快捷方式…", "开始菜单与桌面");
                        let app_exe = target.join(windows_integration::APP_EXE_NAME);
                        if let Some(sm) = windows_integration::start_menu_shortcut_path() {
                            let _ = windows_integration::create_shortcut(&app_exe, &sm, "BakaMusic");
                        }
                        if create_desktop_shortcut {
                            if let Some(dk) = windows_integration::desktop_shortcut_path() {
                                let _ = windows_integration::create_shortcut(&app_exe, &dk, "BakaMusic");
                            }
                        }

                        send_prog(96.0, "正在注册系统信息…", "应用卸载项与协议");
                        let est_kb = ((f.uncompressed_bytes / 1024) as u32).max(1024);
                        let _ = windows_integration::register_uninstall_entry(&target, APP_VERSION, est_kb);
                        if register_protocol {
                            let _ = windows_integration::register_url_protocol(&target);
                        }

                        send_prog(100.0, "安装完成", "已就绪");
                        let _ = p.send_event(UserEvent::EvalJs("window.__setComplete(false);".into()));
                    });
                }
                IpcCommand::Uninstall { purge_data } => {
                    let p = proxy_ipc.clone();
                    let dir = uninstall_dir_ipc.clone();
                    thread::spawn(move || {
                        let send_prog = |pct: f64, stage: &str, detail: &str| {
                            let s = serde_json::to_string(stage).unwrap_or_default();
                            let d = serde_json::to_string(detail).unwrap_or_default();
                            let _ = p.send_event(UserEvent::EvalJs(format!(
                                "window.__setProgress({pct:.1}, {s}, {d});"
                            )));
                        };
                        send_prog(15.0, "正在关闭运行中的 BakaMusic…", "");
                        windows_integration::stop_running_instances();

                        send_prog(40.0, "正在移除快捷方式与注册项…", "");
                        if let Some(dk) = windows_integration::desktop_shortcut_path() {
                            let _ = std::fs::remove_file(dk);
                        }
                        if let Some(sm) = windows_integration::start_menu_shortcut_path() {
                            let _ = std::fs::remove_file(sm);
                        }
                        windows_integration::unregister_system_entries();

                        send_prog(70.0, "正在清理程序文件…", &dir.to_string_lossy());
                        if let Ok(entries) = std::fs::read_dir(&dir) {
                            for entry in entries.flatten() {
                                let path = entry.path();
                                if path
                                    .file_name()
                                    .and_then(|n| n.to_str())
                                    .map(|n| n.eq_ignore_ascii_case("uninstall.exe"))
                                    .unwrap_or(false)
                                {
                                    continue;
                                }
                                if path.is_dir() {
                                    let _ = std::fs::remove_dir_all(&path);
                                } else {
                                    let _ = std::fs::remove_file(&path);
                                }
                            }
                        }

                        if purge_data {
                            send_prog(88.0, "正在清理个人数据…", "");
                            if let Some(user_dir) = windows_integration::user_data_dir() {
                                let _ = std::fs::remove_dir_all(user_dir);
                            }
                        }

                        windows_integration::schedule_self_cleanup(&dir);
                        send_prog(100.0, "卸载完成", "");
                        let _ = p.send_event(UserEvent::EvalJs("window.__setComplete(true);".into()));
                    });
                }
                IpcCommand::Finish { launch, install_dir } => {
                    if launch {
                        let target = if install_dir.trim().is_empty() {
                            windows_integration::default_install_dir()
                        } else {
                            PathBuf::from(install_dir.trim())
                        };
                        let _ = windows_integration::launch_installed_app(&target);
                    }
                    let _ = proxy_ipc.send_event(UserEvent::CloseWindow);
                }
            }
        })
        .build(&window)
        .expect("failed to build installer webview");

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                *control_flow = ControlFlow::Exit;
            }
            Event::UserEvent(user_event) => match user_event {
                UserEvent::EvalJs(script) => {
                    let _ = webview.evaluate_script(&script);
                }
                UserEvent::DragWindow => {
                    let _ = window.drag_window();
                }
                UserEvent::MinimizeWindow => {
                    window.set_minimized(true);
                }
                UserEvent::ResizeWindow(height) => {
                    window.set_inner_size(LogicalSize::new(540.0, height));
                }
                UserEvent::CloseWindow => {
                    *control_flow = ControlFlow::Exit;
                }
            },
            _ => {}
        }
    });
}
