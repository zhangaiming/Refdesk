## Why
左右文本栏把超出可见宽度的字符裁掉，用户无法在原行查看末尾。长段落即使只改动少数字符，也可能因字节数限制而失去行内标记。
## What Changes
左右栏可独立横向滚动；强化行内标记，对长行的局部改动也进行比较。
## Capabilities
### Modified Capabilities
- diff-tools
## Impact
共用文本差异视图、选区和文本比较。
