## ADDED Requirements

### Requirement: 在提交面板修订上一提交
提交面板 SHALL 提供默认关闭的修订复选框，开启后仅修订当前工作树选定的 HEAD。

#### Scenario: 补充暂存文件
- **WHEN** 用户开启修订并以空说明提交暂存文件
- **THEN** Git SHALL 保留原提交说明并将暂存内容写入替代提交。

#### Scenario: 仅修订说明
- **WHEN** 工作树没有暂存改动，用户开启修订并输入新说明
- **THEN** Git SHALL 以新说明修订上一提交，成功后复选框恢复关闭。
