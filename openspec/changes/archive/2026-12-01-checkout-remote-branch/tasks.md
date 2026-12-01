## 1. 实施与验证

- [x] 1.1 在远程分支菜单提供检出入口，复用主题样式、禁用态和新建分支弹窗。
- [x] 1.2 验证同名冲突、上游关系、嵌套名称、真实 Git 检出与完整构建。

Windows Release 实测右键检出 origin/feature/menu-check，确认框预填 feature/menu-check。点击创建并切换后，Git 确认 HEAD 位于新分支且上游正确。严格 Clippy、格式检查和全部 85 项测试通过。
