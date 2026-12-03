# desktop-release-packaging Specification

## Purpose

规定桌面版本的构建验证、打包、完整性校验和下载发布流程，使维护者能从同一版本标签交付可核验的 Windows 与 Apple Silicon 产物。

## Requirements

### Requirement: 从同一版本标签生成两端产物

发布工作流 SHALL 从与 Cargo 版本一致的 `v<version>` 标签生成 Windows x64 EXE 和包含 Apple Silicon 原生 `Refdesk.app` 的 ZIP。两种产物 SHALL 各自提供以最终文件名记录的 SHA-256 校验文件。

#### Scenario: 构建匹配的版本标签
- **WHEN** 在与 Cargo 版本匹配的标签上运行发布工作流且两个平台均通过构建和测试
- **THEN** 两端构建 SHALL 分别上传带版本号的平台产物和对应的 SHA-256 文件供发布核验

#### Scenario: 标签版本与 Cargo 版本不一致
- **WHEN** 发布工作流的 `v<version>` 标签与 Cargo 版本不一致
- **THEN** 打包 SHALL 失败且 SHALL NOT 上传该作业的发布产物

### Requirement: 发布临时签名的 macOS 下载包

用于发布的 macOS ZIP SHALL 包含通过临时签名校验的 `Refdesk.app`。SHA-256 SHALL 覆盖该最终 ZIP。

#### Scenario: 发布 macOS 产物

- **WHEN** 标签 CI 完成 Apple Silicon 应用打包
- **THEN** CI SHALL 核验临时签名，并将最终 ZIP 和 SHA-256 交给发布作业

### Requirement: 自动发布稳定版和签名更新清单

启用自动发布后，稳定版本标签 CI SHALL 在两端构建和测试通过后发布最终包。CI SHALL 将同一批最终产物发布到 GitHub Release 与 COS，并 SHALL 在可匿名下载的包全部可用后更新 COS 的签名清单。

#### Scenario: 两端稳定版产物通过发布校验

- **WHEN** 发布标签匹配 Cargo 稳定版本且 Windows EXE 和临时签名的 macOS ZIP 均已就绪
- **THEN** CI SHALL 发布两端最终产物与校验文件到 GitHub Release，上传可匿名下载的 COS 更新包，并最后发布带签名的更新清单

#### Scenario: 发布失败或旧版重跑

- **WHEN** 任一发布校验失败，或 COS 已有更新版本
- **THEN** CI SHALL 保留已发布的有效清单，且 SHALL NOT 推广不完整的版本或把更新源回退到旧版
