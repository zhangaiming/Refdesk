#![cfg_attr(
    all(not(debug_assertions), target_os = "windows"),
    windows_subsystem = "windows"
)]

mod app;
mod blame;
mod builtin_diff;
mod command_history;
mod desktop;
mod desktop_apps;
mod diff;
mod diff_selection;
mod file_browser;
mod git;
mod graph;
mod history;
mod image_diff;
mod layout;
mod logging;
#[cfg(target_os = "macos")]
mod macos_menu;
mod path_history;
mod settings;
mod shortcuts;
mod syntax;
mod tasks;
mod theme;
mod timing;
mod ui;
mod ui_branches;
mod ui_dialogs;
mod ui_diff;
mod ui_history;
mod ui_image;
mod ui_inspector;
mod ui_layout;
mod ui_recovery;
mod ui_text;
mod ui_workbook;
mod updater;
#[cfg(windows)]
mod window_chrome;
#[cfg(windows)]
mod window_job;
mod workbook_merge;
#[cfg(windows)]
mod workbook_worker;

use anyhow::Context;
use eframe::egui;
use std::path::PathBuf;

fn main() -> eframe::Result<()> {
    let started = std::time::Instant::now();
    let mut paths = Vec::new();
    let mut import = false;
    let mut arguments = std::env::args_os().skip(1).peekable();
    if arguments
        .next_if(|argument| argument == updater::INSTALL_ARGUMENT)
        .is_some()
    {
        let result = updater::run_installer(arguments);
        if let Err(error) = &result {
            let _ = rfd::MessageDialog::new()
                .set_title("Refdesk 更新失败")
                .set_description(format!("{error:#}"))
                .show();
        }
        std::process::exit(i32::from(result.is_err()));
    }
    if arguments
        .peek()
        .is_some_and(|argument| argument == git::REBASE_EDITOR_ARGUMENT)
    {
        let result = arguments
            .nth(1)
            .context("缺少 Git 提交说明文件")
            .and_then(|file| git::run_rebase_editor(&PathBuf::from(file)));
        if let Err(error) = &result {
            eprintln!("{error:#}");
        }
        std::process::exit(i32::from(result.is_err()));
    }
    #[cfg(windows)]
    if arguments
        .peek()
        .is_some_and(|argument| argument == workbook_worker::ARGUMENT)
    {
        std::process::exit(i32::from(workbook_worker::run().is_err()));
    }
    let (runtime_log, log_warning) = match logging::RuntimeLog::open() {
        Ok(log) => (log, None),
        Err(error) => (None, Some(format!("无法初始化运行日志：{error}"))),
    };
    while let Some(argument) = arguments.next() {
        if argument == "--repo" {
            if let Some(path) = arguments.next() {
                paths.push(PathBuf::from(path));
            }
        } else if argument == "--import-smartgit" {
            import = true;
        } else if !argument.to_string_lossy().starts_with('-') {
            paths.push(PathBuf::from(argument));
        }
    }
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../assets/refdesk.png"))
        .expect("embedded Refdesk icon must be a valid PNG");
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_icon(icon)
            .with_inner_size(timing::capture_viewport().unwrap_or([1480.0, 850.0]))
            .with_position([56.0, 62.0])
            .with_min_inner_size([930.0, 610.0]),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    if let Err(error) = eframe::run_native(
        "Refdesk · Git",
        options,
        Box::new(move |context| {
            ui::install_style(&context.egui_ctx);
            let mut desk = app::Desk::new(context, paths, import, started);
            if let Some(mut warning) = log_warning {
                if !desk.status_message.is_empty() {
                    warning.push('\n');
                    warning.push_str(&desk.status_message);
                }
                desk.tell(warning, true);
            }
            #[cfg(target_os = "macos")]
            {
                desk.native_menu = Some(macos_menu::NativeMenu::install(&context.egui_ctx, &desk)?);
            }
            Ok(Box::new(desk))
        }),
    ) {
        tracing::error!(kind = "window_initialization", "app_start_failed");
        let _ = rfd::MessageDialog::new()
            .set_title("Refdesk 无法启动")
            .set_description(error.to_string())
            .show();
        return Err(error);
    }
    if let Some(log) = &runtime_log {
        log.record_exit(started.elapsed());
    }
    Ok(())
}
