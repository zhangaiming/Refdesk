## MODIFIED Requirements

### Requirement: 显式多选暂存

未暂存、已暂存和历史文件列表 SHALL 支持 Windows Ctrl 或 macOS ⌘ 加单击切换多选、Shift 加单击选择连续文件及全选当前筛选结果。Refdesk SHALL 在多选时于文件标题旁显示选中数量，并在已选行右键菜单提供暂存所选和取消暂存所选，分别用同一次 Git 写操作处理其全部字面路径。单文件索引操作 SHALL 在用户触发时立即调度。

#### Scenario: 暂存多个明确选择的文件

- **WHEN** 用户多选未暂存文件并触发暂存所选
- **THEN** Refdesk SHALL 用一条 `git add` 暂存这些文件
- **AND** 成功后 SHALL 按现有操作反馈规则更新文件分组

#### Scenario: 取消暂存多个明确选择的文件

- **WHEN** 用户多选已暂存文件并触发取消暂存所选
- **THEN** Refdesk SHALL 在一次索引操作中取消这些文件的暂存，保留其他暂存记录和工作树文件内容
- **AND** 成功后 SHALL 根据 Git 读回结果更新分组

#### Scenario: 选择文件范围

- **WHEN** 用户选择一个文件，再用 Shift 点击同一分组或同一历史文件列表的另一行
- **THEN** Refdesk SHALL 按当前筛选结果的行顺序选中两端及其间文件
- **AND** 再次用 Shift 点击 SHALL 保留起点并替换范围

#### Scenario: 文件范围起点失效

- **WHEN** 用户用 Shift 点击文件且该分组或历史文件列表没有可用的范围起点
- **THEN** Refdesk SHALL 单独选中该文件并将其用作起点

#### Scenario: 全选筛选后的未暂存文件

- **WHEN** 未暂存文件行获得焦点后用户按 Windows Ctrl+A 或 macOS ⌘+A，或在该行右键选择「全选未暂存」
- **THEN** Refdesk SHALL 选择当前筛选结果中该分组的全部文件，包括滚动区外的匹配文件
- **AND** 全选未暂存的快捷键 SHALL 只在未暂存行获得焦点时生效

#### Scenario: 全选筛选后的已暂存或历史文件

- **WHEN** 已暂存或历史文件行获得焦点后用户按 Windows Ctrl+A 或 macOS ⌘+A，或在该行右键选择对应的全选命令
- **THEN** Refdesk SHALL 选择当前筛选结果中已暂存分组或历史文件列表的全部文件，包括滚动区外的匹配文件
- **AND** 文件筛选框获得焦点时该快捷键 SHALL 全选输入文字

#### Scenario: 多选历史文件

- **WHEN** 用户在单个提交的文件列表或两个提交的对比列表中多选文件
- **THEN** Refdesk SHALL 高亮所选文件，并且差异区一次预览一个文件

#### Scenario: 切换暂存分组

- **WHEN** 用户在未暂存文件已有选区时选择已暂存文件，或从已暂存切换到未暂存
- **THEN** Refdesk SHALL 从当前选择的分组开始新选区，对应批量操作只处理该分组的选择

#### Scenario: 所选未跟踪路径已消失

- **WHEN** 所选的一个未跟踪文件消失且 Git 拒绝本次暂存
- **THEN** Refdesk SHALL 在状态栏显示批次失败和 Git 错误，保留原文件分组并等待之后的状态读取
