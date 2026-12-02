## 1. 拉取行为

- [x] 1.1 更新工具栏命令、确认文案及说明。
- [x] 1.2 在配置默认合并的临时仓库验证分叉变基与自动暂存，构建 Release。

Windows Release 测试通过。临时仓库同时配置 pull.rebase=false 和 branch.main.rebase=false，确认分叉时产生单父提交并恢复本地修改；本地启动器哈希与构建产物一致。
