use super::{Platform, Release, cache_dir, decode_hex, hash_file};
use anyhow::{Context, Result, anyhow, bail, ensure};
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;
use tempfile::TempDir;

pub(crate) const INSTALL_ARGUMENT: &str = "--refdesk-apply-update";
const STAGE_PREFIX: &str = ".refdesk-update-";
const MAC_EXECUTABLE: &str = "Contents/MacOS/refdesk";

impl Platform {
    fn installed_at(self, executable: &Path) -> Result<PathBuf> {
        match self {
            Self::Windows => Ok(executable.to_path_buf()),
            Self::Macos => {
                let executable_dir = executable.parent().context("找不到当前应用位置")?;
                let app = executable_dir.join("../..").canonicalize()?;
                ensure!(
                    app.extension().is_some_and(|ext| ext == "app")
                        && app.join(MAC_EXECUTABLE) == executable,
                    "请先把 Refdesk.app 安装到本机的应用程序文件夹"
                );
                Ok(app)
            }
        }
    }

    fn executable(self, installed: &Path) -> PathBuf {
        match self {
            Self::Windows => installed.to_path_buf(),
            Self::Macos => installed.join(MAC_EXECUTABLE),
        }
    }

    fn staged(self, directory: &Path) -> PathBuf {
        directory.join(match self {
            Self::Windows => "new.exe",
            Self::Macos => "Refdesk.app",
        })
    }
}

pub(crate) struct InstallPlan {
    stage: TempDir,
    target: PathBuf,
    helper: PathBuf,
    previous_hash: [u8; 32],
}

pub(super) fn prepare(release: &Release, package: &Path) -> Result<InstallPlan> {
    let platform = release.platform;
    let current = std::env::current_exe()
        .and_then(|path| path.canonicalize())
        .context("无法确认当前 Refdesk 的安装位置")?;
    let target = platform.installed_at(&current)?;
    let parent = target.parent().context("找不到安装目录")?;
    let stage = tempfile::Builder::new()
        .prefix(STAGE_PREFIX)
        .tempdir_in(parent)
        .context("无法在安装目录写入更新。请检查目录权限")?;
    let staged = platform.staged(stage.path());

    let helper = match platform {
        Platform::Windows => {
            copy_verified(release, package, &staged)?;
            // The cache copy is executable while its verified sibling replaces the old version.
            release.validate_file(package)?;
            package.to_path_buf()
        }
        Platform::Macos => {
            let zip = stage.path().join("download.zip");
            copy_verified(release, package, &zip)?;
            mac_command(
                "/usr/bin/ditto",
                &["-x", "-k"],
                &[&zip, stage.path()],
                "无法解压 macOS 发布包",
            )?;
            fs::remove_file(zip)?;
            mac_command(
                "/usr/bin/codesign",
                &["--verify", "--deep", "--strict"],
                &[&staged],
                "macOS 应用签名校验失败",
            )?;
            platform.executable(&staged)
        }
    };

    Ok(InstallPlan {
        stage,
        target,
        helper,
        previous_hash: hash_file(&current).context("无法读取当前 Refdesk")?,
    })
}

fn copy_verified(release: &Release, from: &Path, to: &Path) -> Result<()> {
    let mut output = File::create_new(to)?;
    release.copy_verified(File::open(from)?, &mut output, |_| {})?;
    output.sync_all()?;
    Ok(())
}

fn mac_command(program: &str, args: &[&str], paths: &[&Path], error: &str) -> Result<()> {
    let status = Command::new(program)
        .args(args)
        .args(paths)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .with_context(|| error.to_owned())?;
    ensure!(status.success(), "{error}");
    Ok(())
}

impl InstallPlan {
    pub(crate) fn launch(self) -> Result<()> {
        Command::new(&self.helper)
            .arg(INSTALL_ARGUMENT)
            .arg(std::process::id().to_string())
            .arg(self.stage.path())
            .arg(self.target)
            .arg(hex::encode(self.previous_hash))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("无法启动更新安装程序")?;
        let _ = self.stage.keep();
        Ok(())
    }
}

pub(crate) fn run_installer(mut args: impl Iterator<Item = OsString>) -> Result<()> {
    let pid = args
        .next()
        .and_then(|arg| arg.into_string().ok()?.parse::<u32>().ok())
        .filter(|pid| *pid > 0 && *pid != std::process::id())
        .context("缺少旧进程编号")?;
    let stage = PathBuf::from(args.next().context("缺少更新准备目录")?);
    let target = PathBuf::from(args.next().context("缺少安装位置")?);
    let previous_hash = args
        .next()
        .and_then(|arg| decode_hex::<32>(arg.to_str()?).ok())
        .context("缺少旧版本校验值")?;
    let platform = Platform::current()?;
    let staged = platform.staged(&stage);
    ensure!(
        stage.is_absolute()
            && target.is_absolute()
            && stage.parent() == target.parent()
            && stage
                .file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with(STAGE_PREFIX))
            && stage
                .symlink_metadata()
                .is_ok_and(|meta| meta.file_type().is_dir())
            && platform.executable(&staged).is_file(),
        "更新准备目录无效"
    );
    let backup = stage.join("previous");
    let result = apply_update(platform, pid, &target, &staged, &backup, previous_hash);
    if !backup.exists() || result.is_ok() {
        let _ = fs::remove_dir_all(&stage);
    }
    result
}

fn apply_update(
    platform: Platform,
    pid: u32,
    target: &Path,
    staged: &Path,
    backup: &Path,
    previous_hash: [u8; 32],
) -> Result<()> {
    wait_for_exit(pid)?;
    let directory = cache_dir();
    fs::create_dir_all(&directory)?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(directory.join("install.lock"))?;
    fs2::FileExt::try_lock_exclusive(&lock).context("另一个 Refdesk 正在安装更新")?;
    let executable = platform.executable(target);
    ensure!(
        hash_file(&executable)? == previous_hash,
        "当前安装已改变，请从已安装的 Refdesk 重新检查更新"
    );

    let launch = || -> Result<()> {
        Command::new(&executable)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("无法重新启动 Refdesk")?;
        Ok(())
    };
    let result = replace_and_launch(target, staged, backup, launch);
    if result.is_err() && !backup.exists() {
        let _ = launch();
    }
    result
}

fn replace_and_launch(
    target: &Path,
    staged: &Path,
    backup: &Path,
    launch: impl FnOnce() -> Result<()>,
) -> Result<()> {
    fs::rename(target, backup).context("无法备份当前安装")?;
    if let Err(error) = fs::rename(staged, target) {
        return restore(backup, target, anyhow!(error).context("无法替换当前安装"));
    }
    if let Err(error) = launch() {
        fs::rename(target, staged)
            .with_context(|| format!("{error:#}。原版保存在 {}", backup.display()))?;
        return restore(backup, target, error);
    }
    Ok(())
}

fn restore(backup: &Path, target: &Path, error: anyhow::Error) -> Result<()> {
    if let Err(restore_error) = fs::rename(backup, target) {
        bail!(
            "{error:#}。无法恢复原版：{restore_error}。原版保存在 {}",
            backup.display()
        );
    }
    Err(error.context("更新未完成，已恢复原版"))
}

#[cfg(windows)]
fn wait_for_exit(pid: u32) -> Result<()> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::{ERROR_INVALID_PARAMETER, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };

    // SAFETY: The returned handle is either null or owned by this process.
    let process = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    if process.is_null() {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) {
            return Ok(());
        }
        return Err(error).context("无法等待旧版 Refdesk 退出");
    }
    // SAFETY: OpenProcess returned a non-null handle with synchronization rights.
    let process = unsafe { OwnedHandle::from_raw_handle(process) };
    let timeout = Duration::from_secs(30).as_millis() as u32;
    ensure!(
        // SAFETY: The handle is valid and has synchronization rights.
        unsafe { WaitForSingleObject(process.as_raw_handle(), timeout) } == WAIT_OBJECT_0,
        "等待旧版 Refdesk 退出超时"
    );
    Ok(())
}

#[cfg(target_os = "macos")]
fn wait_for_exit(pid: u32) -> Result<()> {
    let pid = libc::pid_t::try_from(pid)?;
    let start = std::time::Instant::now();
    loop {
        // SAFETY: Signal zero only queries whether the given process exists.
        if unsafe { libc::kill(pid, 0) } != 0 {
            let error = std::io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::ESRCH) {
                return Ok(());
            }
            return Err(error).context("无法等待旧版 Refdesk 退出");
        }
        ensure!(
            start.elapsed() < Duration::from_secs(30),
            "等待旧版 Refdesk 退出超时"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn wait_for_exit(_pid: u32) -> Result<()> {
    let _ = Duration::ZERO;
    bail!("当前平台不支持更新安装")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacement_keeps_backup_and_launches_the_new_file() {
        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("Refdesk with spaces");
        let staged = directory.path().join("new");
        let backup = directory.path().join("previous");
        fs::write(&target, b"old").unwrap();
        fs::write(&staged, b"new").unwrap();
        replace_and_launch(&target, &staged, &backup, || {
            assert_eq!(fs::read(&target).unwrap(), b"new");
            assert_eq!(fs::read(&backup).unwrap(), b"old");
            Ok(())
        })
        .unwrap();
        assert!(!staged.exists());
    }

    #[test]
    fn failed_replacement_and_failed_relaunch_both_restore_the_previous_file() {
        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().join("Refdesk with spaces");
        let staged = directory.path().join("new");
        let backup = directory.path().join("previous");
        fs::write(&target, b"old").unwrap();

        assert!(
            replace_and_launch(&target, &staged, &backup, || panic!("replacement failed")).is_err()
        );
        assert_eq!(fs::read(&target).unwrap(), b"old");
        assert!(!backup.exists());

        fs::write(&staged, b"new").unwrap();
        assert!(
            replace_and_launch(&target, &staged, &backup, || bail!("failed to launch")).is_err()
        );
        assert_eq!(fs::read(&target).unwrap(), b"old");
        assert_eq!(fs::read(&staged).unwrap(), b"new");
        assert!(!backup.exists());
    }
}
