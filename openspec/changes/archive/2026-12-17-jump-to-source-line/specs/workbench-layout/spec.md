## ADDED Requirements

### Requirement: 按源文件行号跳转
系统 SHALL 在文本差异和逐行追溯视图支持 Ctrl+G。
#### Scenario: 跳转到源文件行
- **WHEN** 用户按 Ctrl+G 输入从 1 开始的有效行号并确认
- **THEN** 视图滚动并突出显示目标行。双栏差异按所选版本定位，必要时临时展开隐藏的上下文。
#### Scenario: 无效行号或取消
- **WHEN** 用户提交无效行号或按 Esc
- **THEN** 无效输入显示提示，Esc 关闭输入框，均不跳转。
