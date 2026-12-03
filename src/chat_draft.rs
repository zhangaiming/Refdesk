use std::sync::mpsc::{self, Receiver};
#[cfg(any(windows, target_os = "macos"))]
use std::{
    io::Write,
    process::{Command, Stdio},
};

pub(crate) fn version_label(version: &crate::git::Version) -> Option<String> {
    use crate::git::Version;
    match version {
        Version::Worktree | Version::ConflictWorktree => None,
        Version::Head(id) => Some(format!("HEAD ({id})")),
        Version::Commit(id) => Some(id.clone()),
        other => Some(other.title().to_owned()),
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Target {
    #[cfg(windows)]
    window: isize,
    #[cfg(target_os = "macos")]
    pid: u32,
}

#[cfg(windows)]
fn chat_window(hwnd: windows_sys::Win32::Foundation::HWND) -> bool {
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
        },
        UI::WindowsAndMessaging::{
            GetWindowTextLengthW, GetWindowThreadProcessId, IsWindowVisible,
        },
    };
    unsafe {
        if IsWindowVisible(hwnd) == 0 || GetWindowTextLengthW(hwnd) == 0 {
            return false;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return false;
        }
        let mut path = [0u16; 1024];
        let mut len = path.len() as u32;
        let ok = QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut len) != 0;
        CloseHandle(process);
        ok && String::from_utf16_lossy(&path[..len as usize])
            .rsplit('\\')
            .next()
            .is_some_and(|s| s.eq_ignore_ascii_case("ChatGPT.exe"))
    }
}

pub(crate) fn current() -> Option<Target> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::{
            Foundation::{HWND, LPARAM},
            UI::WindowsAndMessaging::EnumWindows,
        };
        unsafe extern "system" fn visit(hwnd: HWND, data: LPARAM) -> i32 {
            if chat_window(hwnd) {
                unsafe { *(data as *mut isize) = hwnd as isize };
                return 0;
            }
            1
        }
        let mut window = 0isize;
        unsafe {
            EnumWindows(Some(visit), &mut window as *mut isize as isize);
        }
        (window != 0).then_some(Target { window })
    }
    #[cfg(target_os = "macos")]
    {
        let out = Command::new("/usr/bin/pgrep")
            .args(["-x", "ChatGPT"])
            .output()
            .ok()?;
        Some(Target {
            pid: std::str::from_utf8(&out.stdout)
                .ok()?
                .lines()
                .next()?
                .parse()
                .ok()?,
        });
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        None
    }
}

impl Target {
    pub fn paste(self, text: String, ctx: eframe::egui::Context) -> Receiver<bool> {
        let (tx, rx) = mpsc::channel();
        #[cfg(windows)]
        {
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                IsIconic, SW_RESTORE, SetForegroundWindow, ShowWindow,
            };
            let hwnd = self.window as windows_sys::Win32::Foundation::HWND;
            if !chat_window(hwnd) {
                let _ = tx.send(false);
                return rx;
            }
            unsafe {
                if IsIconic(hwnd) != 0 {
                    ShowWindow(hwnd, SW_RESTORE);
                }
                SetForegroundWindow(hwnd);
            }
        }
        std::thread::spawn(move || {
            let ok = self.insert(&text).unwrap_or(false);
            let _ = tx.send(ok);
            ctx.request_repaint();
        });
        rx
    }

    #[cfg(windows)]
    fn insert(self, text: &str) -> std::io::Result<bool> {
        use std::os::windows::process::CommandExt;
        let Some(root) = std::env::var_os("SystemRoot") else {
            return Ok(false);
        };
        let exe =
            std::path::PathBuf::from(root).join("System32/WindowsPowerShell/v1.0/powershell.exe");
        let mut command = Command::new(exe);
        command
            .creation_flags(0x08000000)
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-STA",
                "-Command",
                include_str!("chat_draft.ps1"),
            ])
            .env("REFDESK_CHAT_WINDOW", self.window.to_string());
        pipe(command, text)
    }

    #[cfg(target_os = "macos")]
    fn insert(self, text: &str) -> std::io::Result<bool> {
        if !pipe(Command::new("/usr/bin/pbcopy"), text)? {
            return Ok(false);
        }
        Ok(Command::new("/usr/bin/osascript").args(["-e",r#"on run argv
tell application "System Events"
    set target to first application process whose unix id is (item 1 of argv as integer) and name is "ChatGPT"
    set frontmost of target to true
    set field to value of attribute "AXFocusedUIElement" of target
    if (role of field is not "AXTextArea") or (not frontmost of target) then error "No active composer"
    keystroke "v" using command down
end tell
end run"#, &self.pid.to_string()]).stdout(Stdio::null()).stderr(Stdio::null()).status()?.success())
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    fn insert(self, _: &str) -> std::io::Result<bool> {
        Ok(false)
    }
}

#[cfg(any(windows, target_os = "macos"))]
fn pipe(mut command: Command, text: &str) -> std::io::Result<bool> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let written = child.stdin.take().unwrap().write_all(text.as_bytes());
    let status = child.wait()?;
    written?;
    Ok(status.success())
}
