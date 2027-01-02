# Windows 仓库问答回归

维护者在 Kit 源码根目录运行 `node scripts/windows-repo-e2e/run.cjs`。这是测试工具，不是用户的 Skill，不进入安装包，不发布版本。要求 Node 24+。测试范例是公开的 `massgravel/Microsoft-Activation-Scripts`，配置可换，不含凭据。不要在仓库里提交测试身份、配置文件、日志或模型请求。

## 先看范围

| 入口 | 做什么 | 不证明什么 |
| --- | --- | --- |
| `plan [--rounds=1\|3] [--web] [--upgrade]` | 离线展开 6 或 18 个问题位置 | 没有发送或安装 |
| `oracle` | 匿名访问 GitHub，独立计算最新开放、已合并各至多 3 条 | 不是 Worker 取得数据的证据 |
| `probe` | 在已登录的非管理员 Windows 11 桌面检查安装、进程版本、IPC、实际 Human、Git 基线和只读预览 | 不创建对象，不发消息，不推理 |
| `rehearse` | 真实创建仅所有者可见的测试 Topic、独立 Jcode Agent，核对访问权，开 DM，核验两个空历史并清理 | 使用保留的无效域名和假凭据；不发问题，不调用真实模型 |
| `run` | 需计费授权，默认以真实 Human CLI 发送；`--web` 改成通过网页发送并双登录复核 | CLI 路径不是 UI 验收；任一单机结果都不是全系统放行 |
| `run --upgrade` | 在专用空闲测试机先走公开 main 的一次跨版更新和同版空操作，再执行对话 | 不接受已预装候选、同版本、跨架构模拟、个人机器或有 Agent 的机器 |

所有入口支持 `--profile=本地文件.json`。按 `mas.json` 的格式填写待测公开仓库的精确名称、数字 ID、已审查的完整 SHA、用途关键词和能核实的相对路径。配置中不要放秘密。先核准这些内容对应同一个仓库和提交，使用受控的单独 Git 检出。项目和临时凭据必须位于不同目录。不能用清理命令重置个人工作区。只支持小型、干净、无链接、无额外文件的本地基线；会检查 Git origin、HEAD 和每个文件相对于该提交的内容。文件受系统拦截时停止，不禁用安全软件，不执行仓库脚本。

**全仓只使用可丢弃的测试副本。** Windows 防护程序可能在读取或暂存时隔离原文件。即使 Agent 没有写权限，原目录也可能变化。全仓预检拒绝与现有 Agent 目录重叠、或无法确认绑定路径的情况；先查全树元数据，有任何文件超过 128 KiB 则在读取正文前停止。若文件被隔离，暂停并保留记录，不恢复隔离物。

**纯文档回归**：在 `plan`、`probe`、`rehearse`、`run` 中一致地添加 `--documents`。配置的 `documents` 必须是 `files` 的明确子集。此模式只从指定提交提取获准文档到新的受保护目录，不读取工作树正文，不恢复脚本，不修改已有 Agent。自带 MAS 配置的文档清单为 README、许可证和模块说明；完整检出中的大型脚本超出单文件上限。两种模式的 `scopeKey` 不同，报告中的 `documents_only` 只能证明文档范围，不可当作完整源码测试。

## 一次配置

在同一普通用户 Windows GUI 环境准备已安装的 SAIRN、官方 Jcode、Git for Windows、已登录的测试 Human。固定 SaaS 源为安装默认值；不允许 Agent 令牌、身份或目录覆盖。只接受新建且无其他参与者的私有 Topic 和新 Agent。即使是只读权限，模型和收件人也可能看到项目内容。只在已批准的机器、Human、公开目录、可见范围及费用内执行。

```powershell
$runner = 'scripts/windows-repo-e2e/run.cjs'
$env:SAIRN_TEST_OWNER = '<先核对身份再填写精确 usr_ ID>'
$env:SAIRN_TEST_PROJECT = '<批准的 Git 仓库根目录绝对路径>'
$env:SAIRN_TEST_VERSION = '0.3.16'
node $runner plan
node $runner probe
```

将核准的 `scopeKey` 固定为 `SAIRN_TEST_SCOPE`。它关联账号、路径、目标提交、配置、架构和目标版本；更换其一需重新核准。跨版本时先填目标版本，用 `plan --upgrade` 获取目标范围；此时不要求旧机器已装目标版本。不可自动对任意新配置授权。

```powershell
$env:SAIRN_TEST_SCOPE = '<已核准的 scopeKey>'
$env:SAIRN_TEST_RUN = 'candidate-0316-prepare-01'
$env:SAIRN_TEST_APPROVE = 'candidate-0316-prepare-01:massgravel/Microsoft-Activation-Scripts:0.3.16:rehearse'
node $runner rehearse
```

`rehearse` 会在真实服务产生临时记录，并移除本轮 Agent、清空自己的测试 DM、软删除本轮 Topic；不承诺抹除服务审计记录。演练与计费测试使用不同 run ID。不确定的写入不自动重新发起。

## 真实问答（必须另获授权）

1. 先在模型网关为专用凭据落实**独立硬限额**，每 6 个问题最多 36 次推理请求，18 个问题最多 108 次。工具启动次数不是模型请求数。`SAIRN_TEST_GATEWAY_CAP` 只是维护者对外部限额的确认，不会替你设置或验证网关。未落实时停留在 `rehearse`，禁止填写确认值。不要共用个人密钥。
2. 用受保护的环境配置将 `SAIRN_TEST_PROVIDER` 指向本机的独立 HTTPS 模型配置文件，不传密钥参数。仅接受 `OPENAI_BASE_URL`、`OPENAI_TOKEN`（或 `OPENAI_API_KEY`）、`JCODE_MODEL`（或 `OPENAI_MODEL`、`OPENAI_MODEL_NAME`），每行一项。测试只在本轮私有目录写归一化副本并在结束后移除。原文件不修改。
3. `--web` 需额外提供隔离测试账号环境 `SAIRN_TEST_EMAIL`、`SAIRN_TEST_PASSWORD`，确保维护机单独装有可解析的 Playwright 和 Chromium。不能使用个人浏览器配置。网页走真实表单、选择指定 Agent、发送、刷新和独立上下文重读。缺少条件时不会回退为 CLI。
4. 按 `runId:owner/repo:version:问题数:cli或web:installed或upgrade` 指定本轮 `SAIRN_TEST_APPROVE`，固定同一个 `SAIRN_TEST_RUN`。用 `node $runner run --rounds=1 --web` 或三轮命令启动。三个问题保持原话，先问用途，再追问实现，最后核对真实 PR，不创建 PR。每轮使用独立 Topic、Agent 和 DM。
5. 一次启动只执行已批准的计划。每题最多等待 180 秒取回回复，末题后再观察 60 秒复核全历史。断言来源、会话、Human、指定 Agent、唯一引用和 Topic 的 `answered_by`；通过本轮测试别名下的只读 JSON 观察 pending 事件、执行结果和本地处理进度。不会访问 SQLite。模型错误提示、PR 限流、快照变化、缺少新事实、漏采事件、响应不唯一都不能算通过。

**可选的滚动升级**：只允许使用上一正式版、从未创建过 Agent 授权的独立测试身份和可丢弃机器。已经撤销的授权也会触发保护。先从托盘正常退出 Desktop，禁止强停。安装器会重新读取 `main`，当前 CLI 不支持原子锁定目标版本；预检后若公开版本变化，实际可能安装较新的正式版本。只有批准在该机安装当时公开的任一正式版本时，才将 `SAIRN_TEST_ROLLING_MAIN` 设为本轮 run ID 并加 `--upgrade`。仅批准特定版本时不要使用该入口。版本偏离仍判失败并停止发问，不降级。按 [发布手册](../../docs/releasing.md) 单独执行发布。

## 证据和失败处理

测试脚本给 `agent create` 留出 135 秒，便于在 CLI 的 125 秒请求时限结束后接收诊断。Worker 准备或登记超时时，查看 `registration_failed` 记录中的阶段和耗时。若 CLI 提供了具体检查项，还会记录 `workerCheck`、`phase`、`attempts` 和 `elapsedMs`。脚本不会为了补日志再次创建 Agent。请先核对原 Topic 的云端连接和本机绑定。

- 输出 JSON 行。检查结果和出错阶段，不能只看进程退出码。演练、问答记录在 `%LOCALAPPDATA%\SAIRN-Repo-QA\<runId>.jsonl`。不记录对话正文、文件内容、模型参数或密钥；ID 仅保存在受控测试环境。换新 run ID 前先核对旧账。
- 若出现 `reconcile_*`、断电、退出异常或遗留锁，先按本轮记录中的 Topic、AgentConnection、原消息 ID 和幂等键读取实时状态，不自动重发、重装或清理不明写入。只有在核对账号、授权、精确别名和空闲状态后才人工处理本轮遗留资源。发现额外消息时保留现场。不要清空已有用户会话。修复后新开一轮，旧记录保留。
- 通过只表示报告所列的范围。文件名与关键词命中不能独立证明技术解释正确；`toolCount` 不是成功读取；消息内容与 GitHub 一致不能证明 Worker 的那次请求；本地处理进度不单独证明远端 ACK。使用 `project-read` 不提供 shell，不能替代 v5 原 `workspace-read` 的整树复制故障。真实请求级取证、锁定对照、撤权、离线与 ACK 丢失、R2 实网故障、写入 PR 和完整双架构发布门槛分别验收。本工具始终输出 `releaseReady: false`。
- 离线测试：`node --test "scripts/windows-repo-e2e/*.test.cjs"`。无 Playwright 时浏览器用例明确跳过。使用合成项目和模拟模型运行官方 Jcode 的 Windows 锁文件用例，见 [Windows 原生离线验证](../../native-daemon/src/bin/worker_impl/jcode/WINDOWS.md#offline-verification)。

## 独立限额实验

`budget.rs` 是非发布的测试构建组件。它不影响上面的普通 `run`，也不是已安装版的内置开关。可用 `rustc --edition=2024 --test scripts/windows-repo-e2e/budget.rs -o <测试输出文件>` 构建独立测试。在受控 QA 构建中，请求发送闭包必须在每次向模型转发之前（包括重试）调用 `reserve()` 并对错误停止发送。编译期固定的私有目录只允许 36 个原子占位，失败不退还，不在续跑时重建目录。实际临时版的验证记录需另外包括二进制摘要、发送许可对应的消息 ID、请求计数和原服务恢复结果。不要通过伪造网关确认在正式安装版上运行。
