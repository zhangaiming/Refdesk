## MODIFIED Requirements

### Requirement: 查看和选择变更来源

Refdesk SHALL 展示工作树与暂存区的文件状态。选中提交 SHALL 显示提交详情及相对其父提交的文件变更，合并提交默认以第一父为比较基准。切换到新的提交或双提交对比且文件列表就绪时，文件视图 SHALL 回到顶部，选中当前筛选结果的第一个文件，并自动打开其内置差异。

#### Scenario: 切换到另一个提交

- **WHEN** 用户在提交图中选中另一个提交且其文件列表包含可见项
- **THEN** 第一条可见文件 SHALL 被选中，下方 SHALL 显示该文件在新提交中的差异

#### Scenario: 选择两个提交

- **WHEN** 用户选中一个提交，再用 Windows 的 Ctrl 或 macOS 的 ⌘ 点击另一个不同的提交
- **THEN** 文件列表 SHALL 切换到这两个提交之间的文件变更，并在有可见项时打开第一条可见文件的差异

#### Scenario: 比较提交范围的两端

- **WHEN** 用户用 Shift 选中一段提交
- **THEN** Refdesk SHALL 以该范围的两端执行双提交比较，沿用现有的比较方向及差异行为

#### Scenario: 新列表没有可见文件

- **WHEN** 新提交没有文件变更，或文件筛选后没有匹配项
- **THEN** 文件列表和差异窗格 SHALL 保持无选中项的状态

#### Scenario: 连续切换提交

- **WHEN** 用户在提交详情加载期间切到另一个提交或工作树
- **THEN** 文件选择和差异 SHALL 只反映当前选区

#### Scenario: 再次点击当前单提交

- **WHEN** 用户再次点击已加载的当前单提交
- **THEN** 文件选择和差异 SHALL 保留

### Requirement: 显式多选暂存

工作树的未暂存文件列表 SHALL 支持 Windows Ctrl 或 macOS ⌘ 加单击切换多选、Shift 加单击选择连续文件及全选当前筛选结果。Refdesk SHALL 提供暂存所选的入口，并用同一次 Git 写操作处理其全部字面路径。单文件暂存 SHALL 在用户触发时立即调度。

#### Scenario: 暂存多个明确选择的文件

- **WHEN** 用户多选未暂存文件并触发暂存所选
- **THEN** Refdesk SHALL 用一条 `git add` 暂存这些文件
- **AND** 成功后 SHALL 按现有操作反馈规则更新文件分组

#### Scenario: 选择文件范围

- **WHEN** 用户选择一个未暂存文件，再用 Shift 点击同一分组的另一行
- **THEN** Refdesk SHALL 按当前筛选结果的行顺序选中两端及其间文件
- **AND** 再次用 Shift 点击 SHALL 保留起点并替换范围

#### Scenario: 文件范围起点失效

- **WHEN** 用户用 Shift 点击未暂存文件且没有可用的范围起点
- **THEN** Refdesk SHALL 单独选中该文件并将其用作起点

#### Scenario: 全选筛选后的未暂存文件

- **WHEN** 未暂存文件行获得焦点后用户按 Windows Ctrl+A 或 macOS ⌘+A，或在该行右键选择「全选未暂存」
- **THEN** Refdesk SHALL 选择当前筛选结果中该分组的全部文件，包括滚动区外的匹配文件
- **AND** 该文件列表快捷键 SHALL 只在未暂存行获得焦点时生效

#### Scenario: 所选未跟踪路径已消失

- **WHEN** 所选的一个未跟踪文件消失且 Git 拒绝本次暂存
- **THEN** Refdesk SHALL 在状态栏显示批次失败和 Git 错误，保留原文件分组并等待之后的状态读取
