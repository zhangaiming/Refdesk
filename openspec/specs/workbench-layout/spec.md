# workbench-layout Specification

## Purpose
用户在检查历史、整理文件和诊断命令结果时，可以分别设置适合当前任务的窗格位置和比例，并将常用排列保存到本地供以后恢复。

## Requirements

### Requirement: Reusable panel arrangements

The workbench SHALL provide independent panel placement, resizing, work-tree and log-graph presets and local layout files.

#### Scenario: Drag a heading in the normal workspace
- **WHEN** the user drags a panel heading onto another visible panel
- **THEN** the destination previews the new position, and releasing there moves the panel and saves the layout

#### Scenario: Restore a saved layout
- **WHEN** the user loads a previously exported layout
- **THEN** panel positions and split proportions match the file

#### Scenario: Reject an invalid layout
- **WHEN** the selected file contains an unsupported or invalid layout
- **THEN** the current arrangement remains usable and an error is shown

### Requirement: Git command output

The workbench SHALL display recent Git commands and their results in an output panel.

#### Scenario: Inspect a command result
- **WHEN** a repository command completes
- **THEN** its entry identifies the repository, command and outcome, including available diagnostic output

#### Scenario: Inspect the latest output from the status bar
- **WHEN** a repository command finishes
- **THEN** the bottom bar shows its last non-empty result line beside the current status even when the Output panel is hidden

#### Scenario: Toggle output visibility
- **WHEN** the user double-clicks the bottom status strip
- **THEN** the Output panel toggles visibility while at least one panel remains visible

### Requirement: 窗格显示菜单

每个工作台窗格 SHALL 在右上角显示三条等长细线的正方形按钮，标准边长为 26 逻辑点，四边均在窗格可见范围内。单击打开与右键菜单同样式的菜单，其中提供「隐藏此窗格」。

#### Scenario: 隐藏与恢复窗格
- **WHEN** 用户在任一窗格菜单中选择「隐藏此窗格」
- **THEN** 隐藏该窗格并保存布局，用户可从「布局 → 显示窗格」重新显示它。仅剩一个窗格时，隐藏选项禁用。

#### Scenario: 查看文件展示选项
- **WHEN** 用户打开文件窗格菜单
- **THEN** 除隐藏选项外，列表模式提供「以树状形式展示」，树状模式提供「以列表形式展示」，主窗格记住选择，旧配置默认使用列表。路径历史窗口的嵌入文件面板提供展示方式切换。

#### Scenario: 对齐标题行按钮
- **WHEN** 仓库或分支窗格同时显示「＋」和三横菜单
- **THEN** 两者在正常可用宽度下均为 26×26 逻辑点，图标居中，上下边缘与同一行的标准按钮对齐。

#### Scenario: 提交图按钮等距排列
- **WHEN** 提交图标题行显示仓库操作与窗格菜单
- **THEN** 从「获取」到三横菜单，相邻按钮的水平间距一致。

### Requirement: 按目录浏览文件变更
文件树 SHALL 在工作树的各个变更分组下独立组织过滤后的路径，在提交中按该提交的目录组织文件。树状模式的分组、目录和文件行均高 20 逻辑点，列表模式行高为 25 逻辑点。切换模式时沿用相同的字号。

#### Scenario: 通过目录右键菜单折叠或展开全部目录
- **WHEN** 用户右键树状文件视图中的目录并选择“折叠全部”或“展开全部”
- **THEN** 仅收起或展开所点目录及其后代，包括已经折叠的目录下的子目录。兄弟目录、其他分组中的同名目录和文件选择保留原状态，列表模式的右键菜单不提供这两个动作。

#### Scenario: 合并单子目录链
- **WHEN** 分组内连续目录只有一个可见子目录且无直属文件
- **THEN** 用斜线连接目录名并显示为一行；分叉或含直属文件的目录结束这一行，子项仅增加一级缩进。

#### Scenario: 同一路径有已暂存和未暂存改动
- **WHEN** 用户折叠已暂存分组中的目录
- **THEN** 未暂存分组中同名目录的展开状态保持原样，文件操作仍按原路径和区域执行。

#### Scenario: 切换展示方式
- **WHEN** 用户在已有选择及目录范围下切换模式
- **THEN** 搜索、目录范围、文件选择和差异继续有效。

### Requirement: 文件树目录批量操作

文件树目录菜单 SHALL 对当前分组、当前筛选结果中该目录及子目录的文件提供与文件多选对应的批量操作。

#### Scenario: 操作已折叠目录
- **WHEN** 用户右键展开或折叠的目录并执行批量暂存或取消暂存
- **THEN** 操作按分组作用于该目录下符合条件的路径，包括重命名所需的原路径，其他分组与兄弟目录保持原状。

#### Scenario: 删除或丢弃
- **WHEN** 用户在目录菜单中选择删除或丢弃改动
- **THEN** 系统按文件多选的资格与确认规则处理具体文件，取消确认保留原状态。

#### Scenario: 复制目录中的文件路径
- **WHEN** 用户右键文件树中的目录并选择「复制路径」
- **THEN** 客户端 SHALL 逐行复制目录下符合筛选条件的文件的仓库相对路径，包括已折叠的子目录内容，不附加版本。

#### Scenario: 在历史版本中打开目录菜单
- **WHEN** 用户右键历史版本文件树的目录
- **THEN** 可使用目录浏览操作，也可通过「复制行号和内容」批量复制带版本的文件路径。工作树写操作仅在工作树视图提供。

### Requirement: 即时折叠文件视图

已加载的文件视图 SHALL 在本地更新分组和目录的可见行。

#### Scenario: 切换展开状态
- **WHEN** 用户点击分组或目录箭头，或使用目录右键菜单折叠或展开子树
- **THEN** 下一帧显示更新后的行，沿用同一文件搜索结果、选区和差异。主文件窗格和路径历史的目录展开均无需等待新的搜索请求。

#### Scenario: 选择可见范围
- **WHEN** 用户在折叠部分目录后全选、按范围选择或定位文件
- **THEN** 按当前可见行的顺序定位，隐藏行不占用滚动位置。

### Requirement: 选择文件树中的目录

文件面板 SHALL 允许用户选择目录行，并对所选路径使用文件命令。

#### Scenario: 选择展开或折叠的目录
- **WHEN** 用户单击目录名
- **THEN** 客户端 SHALL 高亮该目录和同组内包含已选文件的所有下级目录，目录行不重复计数。选择当前分组内该目录及下级目录中符合筛选条件的文件，保持目录展开状态。路径历史的目录只支持只读操作。

#### Scenario: 混选目录和文件
- **WHEN** 用户通过 Ctrl（macOS 为 ⌘）单击增减目录或文件，或通过 Shift 单击选择范围
- **THEN** 客户端 SHALL 对选中的路径去重。已暂存和未暂存分组的选区彼此独立。右键已选目录的批量命令使用当前选区，右键未选目录时仅处理该目录。

#### Scenario: 连续执行快捷命令
- **WHEN** 用户在选中目录后复制、暂存、取消暂存、丢弃改动或删除
- **THEN** 文件面板 SHALL 使用与文件行相同的快捷键、资格和确认规则。暂存或取消暂存完成后，选区 SHALL 跟随确认已移至目标分组的路径。目标目录原有的其他文件不得加入选区。取消确认或操作失败时保留选区。

### Requirement: 按源文件行号跳转
系统 SHALL 在文本差异和逐行追溯视图支持 Ctrl+G。
#### Scenario: 跳转到源文件行
- **WHEN** 用户按 Ctrl+G 输入从 1 开始的有效行号并确认
- **THEN** 视图滚动并突出显示目标行。双栏差异按所选版本定位，必要时临时展开隐藏的上下文。
#### Scenario: 无效行号或取消
- **WHEN** 用户提交无效行号或按 Esc
- **THEN** 无效输入显示提示，Esc 关闭输入框，均不跳转。

### Requirement: 面板快捷键
系统 SHALL 根据当前操作的面板解释通用快捷键。
#### Scenario: 在面板中操作
- **WHEN** 用户按 Ctrl+F 或 Ctrl+C
- **THEN** 支持该操作的活动面板查找或复制本面板内容，其他面板不响应。输入框保留文本编辑快捷键。
#### Scenario: 在代码视图中操作
- **WHEN** 用户在文本差异或追溯中查找、复制、全选、跳转或取消
- **THEN** 两个视图使用相同的快捷键，路径历史中的快捷键不触发背后的面板。

#### Scenario: 键盘切换面板
- **WHEN** 用户按 Ctrl+Shift+数字选择面板
- **THEN** 工作台显示并激活对应面板，后续操作针对该面板。

#### Scenario: 文件与变更导航
- **WHEN** 用户按 Ctrl+L、Ctrl+Shift+L 或 F6、Shift+F6
- **THEN** 文件视图按所选目标打开历史或追溯，差异视图按方向定位相邻变更。
