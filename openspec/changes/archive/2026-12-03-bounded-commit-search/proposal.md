## Why
提交图目前只搜索已经加载的页，容易漏掉较早的提交。
## What Changes
搜索先检查最近 2,000 条提交。未找到且仍有历史时，由用户决定是否继续。“下一条”从当前匹配之后重复此流程。
## Capabilities
### Modified Capabilities
- commit-history
## Impact
提交图搜索、后台历史分页和搜索反馈。
