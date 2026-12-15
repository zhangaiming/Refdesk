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

#[derive(Clone, Copy)]
pub(crate) enum Action<'a> {
    Open,
    Reveal(&'a [PathBuf]),
}

impl Action<'_> {
    pub fn run(self, path: &Path) -> anyhow::Result<()> {
        anyhow::ensure!(path.try_exists()?, "本地路径不存在");
        let path = std::path::absolute(path)?;
        if let Action::Reveal(files) = self {
            let current = files
                .iter()
                .filter(|file| file.exists())
                .map(std::path::absolute)
                .collect::<std::io::Result<Vec<_>>>()?;
            launch(Action::Reveal(&current), &path)?;
            anyhow::ensure!(current.len() == files.len(), "部分文件已不存在");
            Ok(())
        } else {
            launch(self, &path)
        }
    }
}

#[derive(Default)]
pub(crate) struct LocalTargets {
    pub files: Vec<PathBuf>,
    // A missing file still has a useful directory. An empty group opens that folder.
    pub folders: std::collections::BTreeMap<PathBuf, Vec<PathBuf>>,
}

impl LocalTargets {
    pub fn collect(paths: impl Iterator<Item = PathBuf>) -> Self {
        let mut local = Self::default();
        for path in paths {
            let Some(parent) = path.parent() else {
                continue;
            };
            if let Ok(metadata) = path.metadata() {
                if metadata.is_file() {
                    local.files.push(path.clone());
                }
                local
                    .folders
                    .entry(parent.to_owned())
                    .or_default()
                    .push(path);
            } else if parent.is_dir() {
                local.folders.entry(parent.to_owned()).or_default();
            }
        }
        local
    }
}

#[cfg(windows)]
fn launch(action: Action<'_>, path: &Path) -> anyhow::Result<()> {
    use std::{
        os::windows::ffi::OsStrExt,
        ptr::{null, null_mut},
    };
    use windows_sys::Win32::{
        Foundation::RPC_E_CHANGED_MODE,
        System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize},
        UI::{
            Shell::{ILFindLastID, SHOpenFolderAndSelectItems, SHParseDisplayName, ShellExecuteW},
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
            Action::Open | Action::Reveal([]) => {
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
            Action::Reveal(files) => {
                let mut folder = null_mut();
                let mut hr =
                    SHParseDisplayName(wide.as_ptr(), null_mut(), &mut folder, 0, null_mut());
                if hr >= 0 {
                    // ILFindLastID borrows the last component of each absolute PIDL.
                    // Keep the complete allocations alive until Explorer has the group.
                    let mut items = Vec::with_capacity(files.len());
                    let mut children = Vec::with_capacity(files.len());
                    for file in files {
                        let name: Vec<_> = file.as_os_str().encode_wide().chain([0]).collect();
                        let mut item = null_mut();
                        hr =
                            SHParseDisplayName(name.as_ptr(), null_mut(), &mut item, 0, null_mut());
                        if hr < 0 {
                            break;
                        }
                        items.push(item);
                        children.push(ILFindLastID(item).cast_const());
                    }
                    if hr >= 0 {
                        hr = SHOpenFolderAndSelectItems(
                            folder,
                            children.len() as u32,
                            children.as_ptr(),
                            0,
                        );
                    }
                    for item in items {
                        CoTaskMemFree(item.cast());
                    }
                    CoTaskMemFree(folder.cast());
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
fn launch(action: Action<'_>, path: &Path) -> anyhow::Result<()> {
    let mut command = std::process::Command::new("/usr/bin/open");
    match action {
        Action::Open | Action::Reveal([]) => command.arg(path),
        Action::Reveal(files) => command.arg("-R").args(files),
    };
    let status = command.status()?;
    anyhow::ensure!(status.success(), "open 返回 {status}");
    Ok(())
}

#[cfg(not(any(windows, target_os = "macos")))]
fn launch(_action: Action<'_>, path: &Path) -> anyhow::Result<()> {
    std::process::Command::new("xdg-open").arg(path).spawn()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manager_groups_existing_files_and_falls_back_to_existing_parents() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("带 空格,notes.txt");
        std::fs::write(&path, "notes")?;
        let other = dir.path().join("second.txt");
        std::fs::write(&other, "other")?;
        let subdir = dir.path().join("子目录");
        std::fs::create_dir(&subdir)?;
        let targets = LocalTargets::collect(
            [
                path.clone(),
                other.clone(),
                dir.path().join("gone"),
                subdir.join("gone"),
                dir.path().join("missing/child"),
            ]
            .into_iter(),
        );
        assert_eq!(targets.files, [path.clone(), other]);
        assert_eq!(targets.folders.len(), 2);
        assert_eq!(targets.folders[dir.path()], targets.files);
        assert!(targets.folders[&subdir].is_empty());
        std::fs::remove_file(&path)?;
        assert!(Action::Open.run(&path).is_err());
        Ok(())
    }
}
