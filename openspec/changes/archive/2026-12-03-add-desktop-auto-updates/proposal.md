## Why

Refdesk 目前需要手动下载和替换发布包。通过现有版本标签 CI 发布更新源，可以在桌面端发现版本、确认下载和重启安装。

## What Changes

- 在 Windows 顶栏和 macOS 应用菜单加入检查更新，启动后也在后台检查。
- Windows 和 macOS 本地构建默认内置正式发布公钥。
- 用户确认后下载，显示进度和校验状态，下载完成可立即重启安装或取消并保留缓存。
- 在版本标签 CI 核验 Windows EXE 和临时签名的 macOS ZIP 后发布 GitHub Release 和 COS 更新清单。

## Capabilities

### New Capabilities

- `desktop-auto-updates` 覆盖检查、确认下载、缓存复用和重启安装。

### Modified Capabilities

- `desktop-release-packaging` 增加签名更新清单与 GitHub Release、COS 自动发布，macOS 使用临时签名包。

## Impact

涉及桌面菜单、共享对话框、后台下载、平台安装逻辑和 GitHub Actions 发布配置。
