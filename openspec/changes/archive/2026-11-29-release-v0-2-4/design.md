## Decisions

- 同时更新 `Cargo.toml` 和 `Cargo.lock` 的 Refdesk 包版本。从版本准备提交创建同版本标签，由两端 CI 构建发布产物。
- 沿用 0.2.3 的双平台发布方式，在发布说明标明 macOS 包使用 CI 临时签名、未经 Apple 公证。
