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
