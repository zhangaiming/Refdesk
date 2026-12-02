## ADDED Requirements

### Requirement: 分支树按引用类型标注复制菜单

分支树的引用右键菜单 SHALL 根据目标 Git 引用类型显示复制动作。

#### Scenario: 本地或远程分支

- **WHEN** 用户右键打开本地或远程分支的菜单
- **THEN** 菜单 SHALL 显示「复制分支名」，并复制分支的完整显示名称

#### Scenario: 标签

- **WHEN** 用户右键打开标签的菜单
- **THEN** 菜单 SHALL 显示「复制标签名」，并复制标签的完整显示名称
