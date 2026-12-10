use std::path::{Path, PathBuf};

pub(crate) const TRASH_NAME: &str = if cfg!(target_os = "macos") {
    "废纸篓"
} else {
    "回收站"
};

#[cfg(target_os = "macos")]
pub(crate) fn move_to_trash(paths: &[PathBuf]) -> anyhow::Result<()> {
    use objc2_foundation::{NSFileManager, NSURL};
    use std::{ffi::CString, os::unix::ffi::OsStrExt, ptr::NonNull};

    let manager = NSFileManager::defaultManager();
    for path in paths {
        let bytes = CString::new(path.as_os_str().as_bytes())?;
        let address = NonNull::new(bytes.as_ptr().cast_mut()).expect("CString has a buffer");
        // The NUL-terminated path is live for the duration of the call.
        let url = unsafe {
            NSURL::fileURLWithFileSystemRepresentation_isDirectory_relativeToURL(
                address, false, None,
            )
        };
        manager
            .trashItemAtURL_resultingItemURL_error(&url, None)
            .map_err(|error| anyhow::anyhow!("{}：{error}", path.display()))?;
    }
    Ok(())
}

#[cfg(windows)]
pub(crate) fn move_to_trash(paths: &[PathBuf]) -> anyhow::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::{
        Win32::{
            System::Com::{
                CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize,
            },
            UI::Shell::{
                FOF_ALLOWUNDO, FOF_NO_CONNECTED_ELEMENTS, FOF_NOCONFIRMATION, FOF_NOERRORUI,
                FOF_NORECURSION, FOF_SILENT, FOF_WANTNUKEWARNING, FOFX_ADDUNDORECORD,
                FOFX_EARLYFAILURE, FOFX_RECYCLEONDELETE, FileOperation, IFileOperation, IShellItem,
                SHCreateItemFromParsingName,
            },
        },
        core::PCWSTR,
    };

    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let result = (|| {
            let operation: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
            operation.SetOperationFlags(
                FOFX_RECYCLEONDELETE
                    | FOFX_ADDUNDORECORD
                    | FOFX_EARLYFAILURE
                    | FOF_ALLOWUNDO
                    | FOF_NOCONFIRMATION
                    | FOF_WANTNUKEWARNING
                    | FOF_NO_CONNECTED_ELEMENTS
                    | FOF_NOERRORUI
                    | FOF_NORECURSION
                    | FOF_SILENT,
            )?;
            for path in paths {
                let absolute = std::path::absolute(path)?;
                let native: PathBuf = absolute.components().collect();
                let name = native
                    .as_os_str()
                    .encode_wide()
                    .chain([0])
                    .collect::<Vec<_>>();
                let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(name.as_ptr()), None)?;
                operation.DeleteItem(&item, None)?;
            }
            operation.PerformOperations()?;
            anyhow::ensure!(
                !operation.GetAnyOperationsAborted()?.as_bool(),
                "系统中止了回收站操作"
            );
            Ok(())
        })();
        CoUninitialize();
        result
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
pub(crate) fn move_to_trash(_paths: &[PathBuf]) -> anyhow::Result<()> {
    anyhow::bail!("此平台不支持系统回收站操作")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Open,
    Reveal,
}

impl Action {
    pub fn run(self, path: &Path) -> anyhow::Result<()> {
        anyhow::ensure!(path.try_exists()?, "本地路径不存在");
        let path = std::path::absolute(path)?;
        launch(self, &path)
    }
}

pub(crate) fn manager_target(path: &Path) -> Option<(Action, &Path)> {
    if path.exists() {
        Some((Action::Reveal, path))
    } else {
        path.parent()
            .filter(|dir| dir.is_dir())
            .map(|dir| (Action::Open, dir))
    }
}

#[cfg(windows)]
fn launch(action: Action, path: &Path) -> anyhow::Result<()> {
    use std::{
        os::windows::ffi::OsStrExt,
        ptr::{null, null_mut},
    };
    use windows_sys::Win32::{
        Foundation::RPC_E_CHANGED_MODE,
        System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize},
        UI::{
            Shell::{SHOpenFolderAndSelectItems, SHParseDisplayName, ShellExecuteW},
            WindowsAndMessaging::SW_SHOWNORMAL,
        },
    };

    let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    unsafe {
        let init = CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
        anyhow::ensure!(
            init >= 0 || init == RPC_E_CHANGED_MODE,
            "COM 初始化失败（{init:#x}）"
        );
        let result = match action {
            Action::Open => {
                let code = ShellExecuteW(
                    null_mut(),
                    null(),
                    wide.as_ptr(),
                    null(),
                    null(),
                    SW_SHOWNORMAL,
                ) as isize;
                if code > 32 {
                    Ok(())
                } else {
                    Err(anyhow::anyhow!("Windows 返回错误 {code}"))
                }
            }
            Action::Reveal => {
                let mut item = null_mut();
                let mut hr =
                    SHParseDisplayName(wide.as_ptr(), null_mut(), &mut item, 0, null_mut());
                if hr >= 0 {
                    hr = SHOpenFolderAndSelectItems(item, 0, null(), 0);
                    CoTaskMemFree(item.cast());
                }
                if hr >= 0 {
                    Ok(())
                } else {
                    Err(anyhow::anyhow!("文件管理器返回错误 {hr:#x}"))
                }
            }
        };
        if init >= 0 {
            CoUninitialize();
        }
        result
    }
}

#[cfg(target_os = "macos")]
fn launch(action: Action, path: &Path) -> anyhow::Result<()> {
    let mut command = std::process::Command::new("/usr/bin/open");
    if action == Action::Reveal {
        command.arg("-R");
    }
    let status = command.arg(path).status()?;
    anyhow::ensure!(status.success(), "open 返回 {status}");
    Ok(())
}

#[cfg(not(any(windows, target_os = "macos")))]
fn launch(action: Action, path: &Path) -> anyhow::Result<()> {
    let target = if action == Action::Reveal {
        path.parent().unwrap_or(path)
    } else {
        path
    };
    std::process::Command::new("xdg-open").arg(target).spawn()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manager_resolves_clicked_path_or_existing_parent() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("带 空格,notes.txt");
        std::fs::write(&path, "notes")?;
        assert_eq!(
            manager_target(&path),
            Some((Action::Reveal, path.as_path()))
        );
        std::fs::remove_file(&path)?;
        assert_eq!(manager_target(&path), Some((Action::Open, dir.path())));
        assert!(manager_target(&path.join("missing")).is_none());
        assert!(Action::Open.run(&path).is_err());
        Ok(())
    }
}
