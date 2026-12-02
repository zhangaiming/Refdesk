## MODIFIED Requirements

### Requirement: 显式运行远端操作

Refdesk SHALL 通过活动仓库的 Git 提供获取、变基拉取、按 Git 配置拉取及推送。拉取和推送 SHALL 先显示操作确认。Git 返回的操作失败 SHALL 在客户端显示。

#### Scenario: 选择远端操作

- **WHEN** 用户选择「获取」、「拉取」或「原始获取」
- **THEN** 三个入口 SHALL 分别执行 `git fetch --all`、`git pull --rebase --autostash` 和 `git pull`，后两项需先确认

#### Scenario: 拉取无法快进

- **WHEN** 用户确认拉取且本地分支与上游已分叉
- **THEN** 「拉取」SHALL 变基本地提交；「原始获取」SHALL 按当前分支的 Git 配置合并、变基或拒绝分叉，失败时显示错误

#### Scenario: 恢复本地修改发生冲突

- **WHEN** Git 拉取后恢复自动暂存的修改时留下未合并的文件
- **THEN** Refdesk SHALL 报告冲突并刷新仓库状态，由用户处理工作树和暂存记录

#### Scenario: 推送时已有上游

- **WHEN** 用户点推送且当前分支已配置上游
- **THEN** Refdesk SHALL 在普通推送确认中说明将推送全部本地标签
- **AND** 确认后 SHALL 使用当前仓库的 Git 推送配置，成功后向同一远端推送全部本地标签，包含轻量标签和附注标签

#### Scenario: 推送时未配置上游

- **WHEN** 用户点推送且当前本地分支未配置上游
- **THEN** Refdesk SHALL 弹出引导，允许选择已有的远端分支并保存跟踪关系
- **AND** 引导 SHALL 提供默认未勾选的本次推送并自动建立跟踪分支选项

#### Scenario: 推送并自动建立跟踪分支

- **WHEN** 用户勾选自动建立跟踪分支、选择已配置的远端并确认推送
- **THEN** Refdesk SHALL 在确认前说明将推送全部本地标签
- **AND** Git SHALL 推送当前本地分支到所选远端的同名分支，在分支推送成功后设置上游并向所选远端推送全部本地标签
- **AND** 在当前分支或跟踪关系已经改变时，Refdesk SHALL 停止该次首次推送并反馈原因

#### Scenario: 分支已推送但标签推送失败

- **WHEN** 分支推送成功，但随后推送标签时 Git 返回失败
- **THEN** Refdesk SHALL 报告分支已经推送并显示标签错误，然后在后台刷新历史和跟踪引用

#### Scenario: 取消引导或没有可用的远端

- **WHEN** 用户取消引导，或 Git 尚无已配置的远端
- **THEN** Refdesk SHALL 不发出推送命令
- **AND** 缺少远端时 SHALL 提示添加远端并停用首次推送选项
