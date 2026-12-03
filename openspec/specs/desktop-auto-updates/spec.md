# desktop-auto-updates Specification

## Purpose

桌面用户可以从可信的发布源发现新版本，确认下载并在方便时重启安装。已验证的下载在延迟安装后可以继续使用，同时保留原有工作台会话。

## Requirements

### Requirement: 检查桌面更新

Refdesk SHALL 在启动时于后台检查更新，并 SHALL 在 Windows 顶栏和 macOS 应用菜单提供「检查更新」入口。只有严格更新且有当前平台包的已签名稳定版 SHALL 被提示下载。

发现新版对话框 SHALL 依次显示「取消」「跳过此版本」「下载更新」三个按钮。

#### Scenario: 本地构建默认信任正式发布

- **WHEN** 本地构建 Windows 或 macOS 版本时，`REFDESK_UPDATE_PUBLIC_KEY` 未设置或为空
- **THEN** Refdesk SHALL 使用内置正式发布公钥校验更新清单，并 SHALL 在启动时于后台检查更新

#### Scenario: 构建时覆盖发布公钥

- **WHEN** 构建时配置了非空 `REFDESK_UPDATE_PUBLIC_KEY`
- **THEN** Refdesk SHALL 使用该公钥校验更新清单

#### Scenario: 启动没有可用更新

- **WHEN** 启动检查得到当前版本、较旧版本或网络错误
- **THEN** 工作台 SHALL 继续运行，且 SHALL NOT 弹出对话框

#### Scenario: 用户手动检查

- **WHEN** 用户选择检查更新
- **THEN** Refdesk SHALL 告知检查状态和可用版本、已是最新版或失败原因

#### Scenario: 用户跳过一个版本

- **WHEN** 用户在发现新版对话框选择「跳过此版本」
- **THEN** Refdesk SHALL 记录该版本，今后的启动检查 SHALL 略过该版本，手动检查依然 SHALL 能安装该版本，后续更新版本 SHALL 正常提示

### Requirement: 经确认下载并缓存发布包

Refdesk SHALL 在用户确认后显示下载进度，并在下载完成后核验签名清单所载大小和 SHA-256。缓存 SHALL 只接纳完整且已验证的版本包。

#### Scenario: 下载后推迟重启

- **WHEN** 包已通过验证，且用户关闭对话框或选择取消
- **THEN** 当前应用 SHALL 继续运行，再次更新同一发布包时 SHALL 复用重新验证通过的缓存

#### Scenario: 下载中断或缓存遭到破坏

- **WHEN** 下载中断，或缓存内容与签名清单不符
- **THEN** Refdesk SHALL NOT 安装该数据，且 SHALL 保留重新下载的入口

### Requirement: 经确认重启并安装

Refdesk SHALL 在用户选择立即重启后退出旧进程、替换当前 Windows EXE 或 macOS 应用包并启动更新后的应用。更新 SHALL 保留桌面会话配置。

#### Scenario: 安装无法完成

- **WHEN** 目标位置不可写，或替换和启动发生错误
- **THEN** Refdesk SHALL 提示失败，并在修改安装文件后发生失败时尝试恢复原版
