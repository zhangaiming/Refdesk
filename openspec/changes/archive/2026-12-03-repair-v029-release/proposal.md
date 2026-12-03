## Why
v0.2.9 标签对应的包版本仍为 0.2.8，Windows 打包校验拒绝该标签。macOS 专用的应用查找函数还存在返回类型错误，阻止构建。

## What Changes
同步 Cargo 包版本并修复 macOS 返回值。

## Impact
版本元数据、macOS 编译与发布检查。
