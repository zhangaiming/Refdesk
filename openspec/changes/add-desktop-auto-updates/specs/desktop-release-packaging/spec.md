## ADDED Requirements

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

## REMOVED Requirements

### Requirement: 发布经公证的 macOS 下载包

**Reason**: 当前阶段沿用临时签名发布 macOS 版本。
**Migration**: GitHub Release 和 COS 使用标签 CI 生成的临时签名 ZIP 与对应 SHA-256。
