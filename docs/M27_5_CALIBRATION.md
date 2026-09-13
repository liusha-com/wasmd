# M27.5 继续验收（2026-09-08）

M27.5 仍未关闭。本轮完成固定批次本地校准、差异最小化和 CI 配置补充；未执行真实
GitHub Actions、未配置仓库必需检查、未向上游发送报告。

## 固定计划与结果

协议 v2：实例化由 1,000 次测量改为 2,000 次预热、20,000 次测量；两边完全一致。
构建完成后交替采集 A/A、base/head，各三轮，每轮 21 对，共 126 对。未追加重跑，
未修改 15% 退化阈值、15% MAD 上限或 .05 family alpha。原 v1 样本单独保留。
同一 Windows 机器及 Rust 1.85.1；base 为 `c39bb63fac2368a2923c9a5791b558c5a0eaa3da`，
head 为包含 M21–M27 累积修改的 dirty 工作区，不能把差值全部归因于 M27。

| 顺序 | 批次 | 结果 |
| --- | --- | --- |
| 1 | A/A #1 | 7 指标 pass |
| 2 | base/head #1 | 7 指标 pass |
| 3 | A/A #2 | 7 指标 pass |
| 4 | base/head #2 | 7 指标 pass |
| 5 | A/A #3 | 7 指标 pass |
| 6 | base/head #3 | 5 pass，compile 和 HTTP inconclusive |

最后一轮 compile 配对比值 1.150135，sign p=.5，证据不足；HTTP 相对 MAD=.154635
超过 .15。整体校准为 **inconclusive（策略退出码 2）**，不能只引用前五轮绿色结果。
实例化在六轮均通过，噪声下降只支持本机该窗口的改进，不能推出长期稳定性。
三轮 A/A 没有误报警不等于已估计长期误报率，当前保留既有门槛，等待稳定 runner 数据。

探针源码和两侧 probe 已重新构建；CLI 和 lock 未改变，沿用上轮已验证文件，生成新的
v2 构建清单。旧 v1 清单/证据不覆盖。每轮采集器均检查二进制与清单 hash。

## 差异与工作流

WAMR 最小复现移除了 WASI，12 个模式/输入组合中 10 match、2 difference，详情和
未发送草稿见 [差异记录](M27_KNOWN_DIFFERENCES.md)。未确认根因或安全影响。

工作流补充：手动运行必须给出精确 base/head SHA；互操作加入 Windows 和 Linux
矩阵，失败独立保留，Windows 已知差异不豁免。不能将此源码变更描述成 CI 已运行。

校验：Rust fmt、probe 严格 Clippy、9 个统计/身份测试、2 个校准完整性测试、2 个
互操作分类测试以及 actionlint 1.7.12 均通过。校准测试验证缺批次、重复批次、退出码
矛盾时拒绝，以及后续 pass 不能覆盖先前失败。

## 尚待关闭

- 稳定 runner 的后续预先计划采样，处置 compile/HTTP inconclusive；不得重跑直到绿。
- 真实 PR base/head Actions 和仓库必需检查。本机 Git SSH 可读取远端，但没有可用
  GitHub CLI/API 登录，浏览器也处于未登录状态，仓库页面返回 404。没有推送当前累积工作区。
- WAMR 上游报告的发送授权、维护者审核及后续修复/明确处置。草稿不等于已提交。

独立证据包位于 `docs/acceptance/m27-5-calibration.zip`，包含全部 126 对样本、计划、
清单、12 项最小复现、校验日志和脚本副本。旧 `m27-local-governance.zip` 保持原样。

证据包 SHA-256：`3c14f8bf5b1bfbe81d3467a09f208620c290691587432b91f98ddf9ab820753c`。
归档内逐文件 SHA-256 校验通过；六轮原始样本离线重算与保存结果逐项一致。
