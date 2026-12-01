## Context

当前拉取命令显式传入 `--ff-only`，覆盖仓库允许合并或变基的设置。

## Decisions

「拉取」显式传入 `--autostash`，「原始获取」执行普通 `git pull`，由 Git 解析上游、分支配置、快进策略和自动暂存开关。每次确认只执行一次拉取，保留 Git 拒绝操作时给出的原因。

## Risks / Trade-offs

Git 可以在推进 HEAD 后才发现本地修改恢复冲突。验收应同时检查 HEAD、索引和本地修改。
