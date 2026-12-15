#[cfg(not(target_os = "macos"))]
use anyhow::Context;
use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum App {
    Code,
    VisualStudio,
    Antigravity,
    Excel,
    Terminal,
    GitBash,
    Wsl,
}

impl App {
    pub fn name(self) -> &'static str {
        match self {
            Self::Code => "VS Code",
            Self::VisualStudio => "Visual Studio",
            Self::Antigravity => "Antigravity",
            Self::Excel => "Excel",
            Self::Terminal => "Terminal",
            Self::GitBash => "Git Bash",
            Self::Wsl => "WSL",
        }
    }
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Terminal | Self::GitBash | Self::Wsl)
    }
}

pub(crate) struct Installed {
    pub app: App,
    program: PathBuf,
}

pub(crate) fn installed() -> &'static [Installed] {
    static APPS: OnceLock<Vec<Installed>> = OnceLock::new();
    APPS.get_or_init(|| {
        [
            App::Code,
            App::VisualStudio,
            App::Antigravity,
            App::Excel,
            App::Terminal,
            App::GitBash,
            App::Wsl,
        ]
        .into_iter()
        .filter_map(|app| {
            Some(Installed {
                app,
                program: discover(app)?,
            })
        })
        .collect()
    })
}

#[cfg(windows)]
fn discover(app: App) -> Option<PathBuf> {
    use winreg::{RegKey, enums::*};
    let (exe, installs): (&str, &[&str]) = match app {
        App::Code => (
            "Code.exe",
            &[
                "Microsoft VS Code/Code.exe",
                "Programs/Microsoft VS Code/Code.exe",
            ],
        ),
        App::Excel => ("EXCEL.EXE", &["Microsoft Office/root/Office16/EXCEL.EXE"]),
        App::VisualStudio => ("devenv.exe", &[]),
        App::Antigravity => (
            "Antigravity.exe",
            &[
                "Programs/Antigravity/Antigravity.exe",
                "Antigravity/Antigravity.exe",
            ],
        ),
        App::Terminal => ("wt.exe", &["Microsoft/WindowsApps/wt.exe"]),
        App::GitBash => ("git-bash.exe", &["Git/git-bash.exe"]),
        App::Wsl => {
            RegKey::predef(HKEY_CURRENT_USER)
                .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Lxss")
                .ok()?
                .get_value::<String, _>("DefaultDistribution")
                .ok()?;
            ("wsl.exe", &[])
        }
    };
    let key = format!(r"Software\Microsoft\Windows\CurrentVersion\App Paths\{exe}");
    for hive in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        for view in [KEY_WOW64_64KEY, KEY_WOW64_32KEY] {
            if let Ok(value) = RegKey::predef(hive)
                .open_subkey_with_flags(&key, KEY_READ | view)
                .and_then(|k| k.get_value::<String, _>(""))
            {
                let path = PathBuf::from(value.trim().trim_matches('"'));
                if path.is_absolute() && path.is_file() {
                    return Some(path);
                }
            }
        }
    }
    for root in ["LOCALAPPDATA", "ProgramFiles", "ProgramFiles(x86)"]
        .iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        if let Some(path) = installs.iter().map(|p| root.join(p)).find(|p| p.is_file()) {
            return Some(path);
        }
    }
    for dir in std::env::split_paths(&std::env::var_os("PATH")?).filter(|p| p.is_absolute()) {
        let direct = dir.join(exe);
        if direct.is_file() {
            return Some(direct);
        }
        if matches!(app, App::Code | App::Antigravity | App::GitBash)
            && matches!(
                dir.file_name().and_then(|s| s.to_str()),
                Some("bin" | "cmd")
            )
            && let Some(root) = dir.parent()
        {
            let path = root.join(exe);
            if path.is_file() {
                return Some(path);
            }
        }
    }
    None
}

#[cfg(target_os = "macos")]
fn discover(app: App) -> Option<PathBuf> {
    let bundle = match app {
        App::Code => "Visual Studio Code.app",
        App::Excel => "Microsoft Excel.app",
        App::VisualStudio => "Visual Studio.app",
        App::Antigravity => "Antigravity.app",
        App::Terminal => "Terminal.app",
        _ => return None,
    };
    [
        Some(PathBuf::from("/Applications")),
        dirs::home_dir().map(|p| p.join("Applications")),
        Some(PathBuf::from("/System/Applications/Utilities")),
    ]
    .into_iter()
    .flatten()
    .map(|dir| dir.join(bundle))
    .find(|p| p.is_dir())
}

#[cfg(not(any(windows, target_os = "macos")))]
fn discover(app: App) -> Option<PathBuf> {
    let exe = match app {
        App::Code => "code",
        App::Antigravity => "antigravity",
        _ => return None,
    };
    std::env::split_paths(&std::env::var_os("PATH")?)
        .filter(|p| p.is_absolute())
        .map(|p| p.join(exe))
        .find(|p| p.is_file())
}

pub(crate) fn preferred(path: &Path) -> Option<App> {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if matches!(ext.as_str(), "csv" | "xlsx") {
        return Some(App::Excel);
    }
    if matches!(
        ext.as_str(),
        "ts" | "tsx"
            | "jsx"
            | "mts"
            | "cts"
            | "mjs"
            | "cjs"
            | "vue"
            | "svelte"
            | "kt"
            | "kts"
            | "cs"
            | "fs"
            | "fsx"
            | "shader"
            | "hlsl"
            | "cginc"
            | "compute"
            | "asmdef"
            | "gd"
            | "swift"
            | "ps1"
            | "psm1"
            | "csproj"
            | "toml"
            | "zig"
            | "dart"
    ) || crate::syntax::is_code(path)
    {
        return Some(App::Code);
    }
    None
}

impl Installed {
    pub fn launch(&self, path: &Path) -> anyhow::Result<()> {
        let mut command = self.command(path)?;
        #[cfg(target_os = "macos")]
        anyhow::ensure!(command.status()?.success(), "无法启动 {}", self.app.name());
        #[cfg(not(target_os = "macos"))]
        command
            .spawn()
            .with_context(|| format!("无法启动 {}", self.app.name()))?;
        Ok(())
    }

    fn command(&self, path: &Path) -> anyhow::Result<Command> {
        let path = std::path::absolute(path)?;
        if self.app.is_terminal() {
            anyhow::ensure!(path.is_dir(), "文件所在目录不存在");
        } else {
            anyhow::ensure!(path.is_file(), "工作树中没有此文件");
        }
        #[cfg(target_os = "macos")]
        let mut command = {
            let mut c = Command::new("/usr/bin/open");
            c.arg("-a").arg(&self.program);
            c
        };
        #[cfg(not(target_os = "macos"))]
        let mut command = Command::new(&self.program);
        #[cfg(windows)]
        match self.app {
            App::Terminal => {
                command.arg("-d");
            }
            App::Wsl => {
                use std::os::windows::process::CommandExt;
                command
                    .creation_flags(windows_sys::Win32::System::Threading::CREATE_NEW_CONSOLE)
                    .arg("--cd");
            }
            App::GitBash => {
                let mut argument = std::ffi::OsString::from("--cd=");
                argument.push(&path);
                command.arg(argument);
            }
            _ => {}
        }
        if self.app != App::GitBash {
            command.arg(&path);
        }
        Ok(command)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shortcuts_match_file_type() {
        for name in ["Report.CSV", "Book.XlSx"] {
            assert_eq!(preferred(Path::new(name)), Some(App::Excel));
        }
        for name in ["market.cs", "ui.RS", "app.tsx", "effects.shader"] {
            assert_eq!(preferred(Path::new(name)), Some(App::Code));
        }
        for name in ["notes.txt", "book.xlsx.bak", "photo.png"] {
            assert_eq!(preferred(Path::new(name)), None);
        }
    }
    #[test]
    fn editor_receives_the_clicked_file_as_one_argument() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("测试 name & value.CSV");
        std::fs::write(&path, "")?;
        let app = Installed {
            app: App::Excel,
            program: "Excel".into(),
        };
        let command = app.command(&path)?;
        assert_eq!(command.get_args().last(), Some(path.as_os_str()));
        Ok(())
    }

    #[test]
    fn terminal_receives_the_selected_parent_directory_itself() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let folder = dir.path().join("项目 docs");
        std::fs::create_dir(&folder)?;
        let terminal = Installed {
            app: App::Terminal,
            program: "terminal".into(),
        };
        let command = terminal.command(&folder)?;
        assert_eq!(command.get_args().last(), Some(folder.as_os_str()));
        Ok(())
    }
}
