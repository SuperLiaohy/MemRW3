# MemRW3 共享调试会话的 MCP 设计与代码审计

基线为 `master@f01bb2a`。本文是设计提案，当前程序还没有 MCP 端点。[核心工具契约](tools.json) 可用于评审和编写契约测试。

**建议在已打开的 MemRW3 进程内提供本机 MCP 服务。** Agent 在固件项目中修改代码、调用原有构建工具，构建成功后提交带 DWARF 的 ELF/AXF、内容摘要和验收条件。MemRW3 使用用户已连接的探针完成一次板上验证。GUI 和 Agent 看到同一份停机现场，Agent 据此决定是否修改代码再构建。

首版支持两类验证。固件自检在结果写入后停机，只有本轮映像校验成功、目标因指定断点停下且 RAM 整数断言成立，才返回 `passed`。算法调优通过[限时 CSV 录制与时间窗口读取](csv.md)比较多轮运行的误差、峰值和波动。两者可以串联，先在同一检查点确认初始条件，再从该处继续运行并采样。

## 1. 审计发现

以下证据链接固定到审计基线。当前实现的接口见[架构说明](../../ARCHITECTURE.md)。边界重构后，探针命令队列已经私有化，应用层和 Worker 都检查烧录时的采集状态，符号追踪按整批提交。映像一致性、共享会话仲裁、独立调试生命周期和限时 CSV 录制仍是后续工作。

优先级表示对自动闭环的影响。P0 应在允许 Agent 操作真机前解决，P1 应在开放共享调试前验证。表中风险来自代码路径分析，未在真机上复现。

| 优先级 | 证据和触发条件 | 闭环需要的约束 |
| --- | --- | --- |
| P0 | [烧录](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/app/flash.rs#L12)只发送路径。[符号同步](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/app/probe.rs#L237)看变量树的 generation。[Worker](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/probe/worker/mod.rs#L963)又分别加载行表、代码和 DebugInfo。原路径重新构建时，可能烧入 B，仍用 A 的地址调试。 | 一次读取并校验构建摘要。所有消费者使用同一份不可变数据。每次成功部署都换代，包括同名文件。 |
| P0 | [GUI](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/app/flash.rs#L16)拒绝采集期间烧录，[Worker 的 Flash 分支](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/probe/worker/mod.rs#L769)只检查扩展名。[发送 Flash](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/probe/worker/mod.rs#L119)还会提前打断源码步进。直接接 Worker 会绕过限制。 | 在入队前仲裁，在 Worker 开始操作前复核。未授权、采集活跃或忙时拒绝，不能触发步进中断。 |
| P0 | [调试启动和控制](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/probe/worker/debug.rs#L163)依赖全局采集。[DebugPlugin](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/ui/debug_plugin/mod.rs#L357)在采集关闭时主动发 Stop。[Chart](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/ui/chart_plugin/panel/data.rs#L36)在采集启动时可能用 `File::create` 覆盖已有日志。 | 独立表示调试生命周期。Agent 调试不启动采集、不触发 CSV、不清空用户图表。 |
| P1 | [Chart 日志](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/ui/chart_plugin/panel/data.rs#L143)依赖 GUI 帧，按时间戳合并数据并保留六位小数。[环形队列](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/model/ring_buffer.rs#L29)满时丢弃旧样本，[采集端](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/probe/session.rs#L165)未统计丢弃次数。 | 显式录制使用独立队列、精确数值和丢样统计。读取已有 Chart CSV 时标明精度与完整性限制。 |
| P0 | [烧录后](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/probe/session.rs#L300)自动 `reset()` 并运行。[Start(Reset)](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/probe/worker/debug.rs#L169)在调试已激活时直接成功返回。串接两条命令可能漏掉早期代码，甚至没有执行预期的暂停。 | 新增烧录后的 `ResetHalt` 路径，确认停机后安装断点再运行。分别报告写入、校验和复位结果。 |
| P0 | [RunTo](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/probe/worker/debug.rs#L324)在 run 后只查一次状态，可能立即停下，也可能先返回 Running。[后续停机](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/probe/worker/snapshot.rs#L24)通过无请求 ID 的事件发布。[加载 ELF](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/probe/worker/mod.rs#L1000)也会递增 stop_id。 | 从发命令前就追踪本次运行。同步回执和后续事件均参与判定，必须核对连接、映像、运行轮次、停止原因和实际 PC。 |
| P1 | [Worker](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/probe/worker/mod.rs#L185)的连接、复位和烧录回执缺少请求 ID。[App](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/app/probe.rs#L222)只保留最新快照。[插件](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/ui/debug_plugin/mod.rs#L178)有自己的计数器，并用 [handled ≥ pending](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/ui/debug_plugin/mod.rs#L321)解除等待。 | 全局分配命令 ID，按来源精确回执。防止 MCP 的回执清除 UI 的待处理请求，或后续轮询盖掉错误。 |
| P1 | [当前事件消费](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/app/shell.rs#L15)依赖 GUI 帧，[事件接收端](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/probe/worker/mod.rs#L218)只有一个。原生文件对话框等场景可能延迟 UI 处理。 | 由后台协调器独占接收端。完成、超时和清理独立于 GUI 帧率。 |
| P1 | [加载 ELF](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/ui/variable_tree_panel.rs#L613)与[追踪变量](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/ui/variable_tree_panel.rs#L665)分开。追踪逐项修改池，部分失败仍重建槽位。即使未采集，[停机时的 Latest](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/probe/worker/mod.rs#L647)和 [SVD](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/ui/table_plugin/svd_panel/mod.rs#L232)也可能读板。 | 烧录前冻结旧槽位和在途请求，换代后重新解析或禁用失效绑定。断言使用停机后新读数。 |
| P1 | [断点解析](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/probe/worker/breakpoints.rs#L295)允许向后寻找 32 行。[批量替换](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/probe/worker/breakpoints.rs#L409)会清除全部逻辑断点，单项安装错误可能只体现在状态里。[保存配置](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/ui/debug_plugin/mod.rs#L494)会持久化逻辑断点。 | 自动验收严格匹配源码位置，检查实际安装结果。临时断点单独持有，保留用户断点和配置。 |
| P1 | [自动连接](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/probe/session.rs#L232)允许不指定探针，指定时取首个匹配项。[连接回执](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/probe/worker/mod.rs#L868)回传请求选择器，不能证明物理板身份。 | 只使用 GUI 已明确授权的现有连接。目标不唯一或无法确认时禁止自动烧录，断链后不自动换板。 |

### 可直接复用的部分

- [ProbeWorker](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/probe/worker/mod.rs#L425) 已用作用域区分 Session 独占操作与 Core 操作。继续由这一个线程持有硬件和 `DebugInfo`。保留 [PluginAction](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/app/actions.rs#L9) 作为插件出口。
- [SymbolPath 和 trace_exact](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/dwarf/model.rs#L313) 支持精确查找静态变量、结构体字段和数组元素。[HwBreakpointTable](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/probe/worker/breakpoints.rs#L7) 支持同地址引用计数。
- [DebugSnapshot](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/model/debug.rs#L384) 已有目标状态、PC、栈帧、局部变量和警告。[源码步进](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/probe/worker/source_step.rs#L109) 已有限时和独立中断机制。保留两者，给 Agent 提供受限的结构化视图。

## 2. 共享同一个 GUI 会话

```mermaid
flowchart TD
    Agent -->|编辑、构建、计算摘要| Build[固件工作区]
    Build -->|ELF 或 AXF 路径及摘要| Agent
    Agent <-->|本机 Streamable HTTP| MCP
    subgraph MemRW3 进程
        GUI[GUI 插件] -->|PluginAction| App
        App <-->|用户操作与显示状态| C[SessionController]
        MCP[MCP 适配器] <-->|工具请求与结果| C
        C <-->|命令、回执与状态变化| W[ProbeWorker]
        W --> S[唯一的 probe-rs Session]
    end
    S --> Board[开发板 core 0]
```

保留单一桌面二进制。在 GUI 启动后由用户按需开启服务，使用 [Rust SDK rmcp](https://github.com/modelcontextprotocol/rust-sdk#transports) 的 Streamable HTTP 支持，在独立运行时处理请求。只监听 `127.0.0.1` 的指定端口，使用 `/mcp`。端口冲突要明确报错，多个 GUI 实例用不同端点和实例 ID。关闭 GUI 时停止接收请求，等待在途烧录到达安全边界。未启动 GUI 时服务不可用。

| 建议模块 | 职责 |
| --- | --- |
| `src/mcp/` | 验证调用身份、参数和输出大小，转换 MCP 工具与领域请求。无权直接操作 Worker。 |
| `src/app/controller.rs` | 后台协调器持有 `ProbeWorkerHandle` 和唯一 `event_receiver`。接收 GUI 和 MCP 意图，分配 ID、仲裁控制权、跟踪操作、向两端分发结果。 |
| `src/app/artifact.rs` | 在受限的后台任务中打开产物、校验摘要、解析静态模型，生成不可变的映像对象。 |
| `src/app/csv.rs` | 后台写入每轮独立 CSV，登记文件、映像及采样质量，按时间窗口读取和统计。 |
| `src/model/automation.rs` | 会话版本、操作状态、停机引用、判定结果和稳定错误码。无网络或 GUI 类型。 |
| `src/probe/worker/` | 新增预检、独占部署和定点读取命令。持有临时断点、硬件超时与清理逻辑。 |

### 事件路由

GUI 与 MCP 共用一条有界的控制请求通道。协调器把 `command_id` 映射到来源、原始请求和操作阶段。每个已接受的命令必须得到一次终态回执，含拒绝、断链和 Worker 退出。后台状态变化单独发布，只有对应的回执才能结束命令等待。GUI 可以合并显示快照，不能丢失命令完成和映像切换事件。通道满时返回 `busy`，为人工接管和中断留出独立通道。不要把 `MemRW3App` 放进跨线程互斥锁。

### 人工接管

GUI 显示当前 Agent、目标、映像摘要、阶段和“接管”。同一连接同时只有一个控制者。用户可观察同一停机现场、查看代码和快照。用户发起继续、复位、断开、切换映像或禁用调试时先撤销 Agent 控制权，取消排队的旧命令，再在硬件安全边界执行人工操作。烧录提交后不能抢占，GUI 应显示接管待生效。失去控制权后禁止自动继续或重新烧录。

### 调试与采集

引入独立的调试生命周期，区分依赖全局采集的 GUI 调试与可独立运行的共享调试。同步修改 Worker 的状态检查、插件自动 Stop、工具栏和快捷键。保留用户手动全局停止的语义。交还时 GUI 继承当前停机现场，允许手动继续或结束调试。采集活跃时返回 `acquisition_active`，包括 `running=false` 但 `acquisition_requested=true`。补充“结束采集并保持暂停”的人工入口，[现有全局按钮](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/ui/control_bar.rs#L568)在 Halt 时禁用。首版不自动恢复采集、日志和 SVD 轮询。

## 3. 工具与调用示例

首版提供下表前八个工具。源码步进等交互式操作在双轮验收后加入。板上验证、操作查询和两项 CSV 工具的输入输出结构见 [tools.json](tools.json)。工具名和字段均为提案。

| 工具 | 关键参数 | 行为 |
| --- | --- | --- |
| `memrw_session` | 无 | 返回当前实例、会话、目标别名、core、调试和采集状态、映像摘要、控制权限、剩余烧录次数、当前操作、已授权的 CSV 文件引用与 `state_token`。停机时附上可用的 `stop_ref`。不自动连接。 |
| `memrw_run_check` | 会话、状态令牌、操作 ID、产物、检查点、整数断言、运行限时 | 提交一次异步验证，立即返回受理或拒绝。受理仅表示已登记。 |
| `memrw_result` | `session_id, operation_id, wait_ms` | 立即查询或短暂等待，返回阶段、硬件影响和最终证据。重复查询无硬件副作用。 |
| `memrw_inspect` | `session_id, stop_ref, sections, frame?, cursor?, limit?` | 读取本次停机已捕获的 PC、栈、寄存器、局部变量或附近汇编。默认给前 5 帧，按页展开。缺失数据明确标注。 |
| `memrw_csv_start` | 会话、状态令牌、操作 ID、文件名、变量、时长、采样间隔、启动方式 | 设置新 CSV 并限时录制。可从运行态开始，或显式从指定停机现场继续。通过 result 获取 `csv_id`。 |
| `memrw_csv_read` | `csv_id, start_ms, end_ms, columns?, mode, offset?, limit?` | 对已授权的 CSV 按时间段取原始行或统计摘要。可跨固件版本回看，无需操作探针。 |
| `memrw_cancel` | `session_id, operation_id` | 幂等地请求取消，返回 `requested / deferred / already_finished`，用 result 查最终状态。 |
| `memrw_release` | `session_id, state_token` | 空闲时交还控制，保留 GUI 连接及目标当前状态。在途时先取消并等待清理。 |
| `memrw_debug` | 会话、状态令牌、操作 ID、动作、`stop_ref?`、限时 | 后续支持 `halt / step_into / step_over / step_out / run_to / continue_until_stop`。从停机出发的动作必须指明现场。返回操作 ID，正常停机结果为 `stopped`。 |

**各标识的有效范围**

- `session_id` 由 GUI 为本次物理连接生成，断开、重连或进程重启就更换。`state_token` 是协调器给出的状态版本，在控制权、连接、映像、调试执行或采集意图改变时失效。提交操作时原子比较并消耗版本。后台轮询和仅查看源码不改变它。
- `operation_id` 由调用方在发请求前生成。服务按调用者、会话和操作 ID 去重，先查已登记操作再校验状态版本。同一参数重发返回原受理记录，参数改变返回 `id_conflict`。整次连接内保留去重记录，容量用尽时拒绝新操作。请求丢失时先查原 ID。进程重启、结果未知或连接丢失时禁止自动换 ID 重烧。
- `stop_ref` 是不透明引用，绑定会话、映像代次、执行轮次、`stop_id` 和快照缓存版本。继续、复位、换映像、失联、重建变量缓存时使旧引用失效。GUI 切帧只改变 GUI 选择。Agent 的只读查看不应发送会改变 GUI 选中帧的 `SelectFrame`。
- 每次调用都检查身份及权限，以上标识不能替代认证。按 [MCP Tools 规范](https://modelcontextprotocol.io/specification/2026-07-28/server/tools)提供 `structuredContent` 和兼容文本。请求被拒绝或结果不可查询时用 `isError: true`。成功查到的板上失败是一份有效结果。协议错误和工具执行错误分开处理。
- `phase` 在执行中表示当前阶段，结束后表示产生结果的阶段。查询不到历史操作时返回 `status=error, phase=lookup, flash=unknown, error_code=operation_unknown`。错误码从领域错误枚举生成，禁止解析本地化提示文案。

### 从失败到下一轮

1. Agent 按固件项目自己的命令构建，退出码非零时只处理编译错误。确认输出属于本次构建，可用独立输出目录或构建清单。计算产物 SHA-256。摘要只能验证字节一致，不能证明旧产物来自本轮源码。
2. 调用 `memrw_session` 确认 GUI 授权的目标和状态，向 `memrw_run_check` 提交以下示例参数。示例中的文件、摘要、行号和返回值均为虚构数据。

```json
{
  "session_id": "session_demo",
  "state_token": "version_17",
  "operation_id": "check_001",
  "artifact": {
    "path": "build/app.axf",
    "sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
  },
  "checkpoint": { "path": "src/selftest.c", "line": 87 },
  "expect": { "symbol": "g_selftest.result", "equals": "0" },
  "run_timeout_ms": 3000
}
```

3. 收到 `{"operation_id":"check_001","accepted":true}` 后，按下例调用 `memrw_result`。若仍为 `pending`，对同一个操作继续查询。第二段 JSON 展示一次断言未通过的终态。

```json
{
  "session_id": "session_demo",
  "operation_id": "check_001",
  "wait_ms": 2000
}
```

```json
{
  "operation_id": "check_001",
  "status": "failed",
  "phase": "evaluate",
  "flash": "verified",
  "artifact_sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
  "generation": "8",
  "stop": {
    "ref": "stop_demo_18",
    "reason": "hardware_breakpoint",
    "pc": "0x080012a4",
    "path": "src/selftest.c",
    "line": 87,
    "checkpoint_hit": true
  },
  "observation": { "symbol": "g_selftest.result", "type": "i32", "expected": "0", "actual": "-3" },
  "warnings": []
}
```

4. Agent 用 `stop.ref` 获取调用栈和相关局部变量，结合源码定位 `-3` 的来源。修改后重新构建，重新获取状态版本，用新操作 ID 提交同一验收条件。源码改动导致行号变化时根据语义重新定位检查点。两轮结果按映像摘要、实际位置和观测值对照。
5. 自检 `passed` 后可交还控制，或按照[调优示例](csv.md)继续录制并分析时序数据。只有 `failed` 表示已观测到断言值不符。`inconclusive` 表示未取得可靠判据，先诊断停机、符号或采样问题。基础设施错误、未知烧录结果、人工接管、重复相同失败或达到 GUI 设置的次数和时间上限时结束自动循环。

## 4. 一次板上验证的执行顺序

| 阶段 | 在哪执行 | 必须满足的条件 |
| --- | --- | --- |
| `preflight` | 协调器与 Worker | 复核授权、唯一目标、空闲状态与采集意图。验证产物、精确检查点、断言符号和可写范围。尚未动板时失败保留旧会话。 |
| `quiesce` | Worker | 阻止新 SVD、槽位更新和写入，排空或拒绝旧代命令，停用旧采集计划。清理临时和已安装断点，保留用户逻辑断点。清理失败则禁止烧录。 |
| `program` | Worker 外层 Session | 通过现有退出 Core 作用域的模式独占 Session。提交前最后一次检查授权，记账并使旧现场失效。烧录和校验通过后提交新映像代次，向 GUI 发布 `ProgramCommitted`。 |
| `reset_halt` | Worker | 使用一次显式 [reset_and_halt](https://docs.rs/probe-rs/0.31.0/probe_rs/struct.Core.html#method.reset_and_halt) 并核实核心已停。保留 GUI 原有手动烧录后运行的选项。不要先调用现有自动运行的烧录尾部。 |
| `arm` | Worker | 按新映像重新解析用户源码断点。旧绝对地址断点待人工确认。临时检查点复用同地址硬件槽，检查安装结果和容量。失败时保持暂停。 |
| `run` | Worker 与协调器 | 在 run 前记录基线和等待条件。从确认发出 run 起计算单调时钟期限。观察首次真实停机、失联、锁死、接管或超时。 |
| `evaluate` | Worker | 仅在目标因本次检查点暂停时读指定的 RAM 整数，记录真实类型和值。保持停机供 GUI 和 Agent 查看。 |
| `cleanup` | Worker 与协调器 | 释放本操作持有的临时断点引用，检查清理结果。保存首个终止原因和硬件影响，发布最终结果。不得在清理失败后报告通过。 |

### 同一份映像贯穿所有阶段

- 只从 GUI 授权的本地构建目录接受相对路径。限制大小，拒绝越界、网络路径、设备路径和链接绕出目录。基于已打开文件验证最终位置并读入 `Arc<[u8]>`，按实际字节校验 SHA-256。检查真实 ELF 格式、目标 ISA、字节序、可用行表和需要的符号。只允许明确支持的板型与 core 0。
- 可复用 [load_elf_model_from_bytes](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/dwarf/extract/mod.rs#L261)，为 [load_source_index](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/dwarf/extract/mod.rs#L342) 和 [ProgramCode::load](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/probe/worker/code.rs#L35) 增加字节入口。已核对锁定版本源码，`probe-rs 0.31.0` 支持 `FlashLoader::load_image` 读取 `Cursor`，用 `data()` 检查实际载荷范围后执行带校验的 `commit`。还需确认涉及的完整擦除扇区均在许可范围内，禁止整片擦除和未授权区域。
- `probe-rs-debug 0.31.0` 的 `DebugInfo::from_raw` 可解析同一份数据，但 `from_file` 还会构造 `addr2line::Loader`。首版建议用只读私有快照文件调用 `from_file`，保持当前符号化行为。文件由服务独占创建并校验，随代次释放。预检结果暂存在 Worker，避免直接调用[会清掉旧模型的加载路径](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/probe/worker/mod.rs#L1018)。正式切换时 GUI 应用同一静态模型和代次，禁止再从原构建路径触发第二次加载。
- 烧录提交后失败可能已改变设备。记录 `flash=unknown`，阻断旧地址读取和自动重试。已校验但复位失败则保留 `flash=verified`，仅允许检查或恢复复位。切换映像后重新追踪所有变量，保持原绑定 ID，无法解析的绑定禁用并提示。等待新槽位确认再允许采集。旧轨迹单独保留，不混入本轮读数。

### 可信的停机判定

1. 按映像索引和 GUI 的路径映射解析检查点，要求唯一、精确的文件和可执行行。歧义、重定位或没有行表时返回候选位置并停止。检查点应放在结果已经写回的位置，避免编译优化造成观察点漂移。
2. 使用 `SymbolPath::parse` 和 `trace_exact`，只接受唯一、非位域、宽度与类型一致的整数，读区间必须完全位于已授权 RAM 中。按类型检查期望值范围。首版可限定小端目标。禁止通过指针解引用或读外设凑出断言。
3. 在 Worker 中为本次执行建立 `run_id`，将已解析地址和期限与它关联。统一处理 run 后的即时停机与后续轮询停机。先校验会话、映像和执行轮次，再核对新停机、可信的硬件断点原因、按 ISA 规范化的 PC 和已安装临时断点的地址。任一不符都不能判通过。用户断点提前命中、异常、锁死或原因不明时返回 `inconclusive`，保留现场，禁止自动继续。
4. 命中后在同一次停机内让 Worker 直接读值，按目标字节序和符号位解码。不要用 [LatestValue](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/model/variable_pool.rs#L45) 的上一次样本。缺失、被优化掉、读失败时不能填零。值相等且清理成功为 `passed`，已可靠读出但不相等为 `failed`。JSON Schema 只能约束结构，比较值、校验哈希及 PC 归属由领域代码完成。

### 中断与恢复

| 情况 | 应有行为 |
| --- | --- |
| HTTP 断开或查询超时 | 按 [MCP 取消规则](https://modelcontextprotocol.io/specification/2026-07-28/basic/patterns/cancellation)结束该请求。提交动作只负责登记独立作业，断开查询不撤销已受理作业。未收到回执时用原操作 ID 查询。 |
| 排队或预检中取消 | 移除任务，提交硬件操作前再次检查取消标志。保留旧快照，`flash=not_started`。 |
| 已进入烧录 | 延迟取消，保留独占权，等待底层调用返回并记录校验结果。尽可能停机，跳过后续运行。驱动卡死时标记结果未知，不能由第二个 Worker 接管。 |
| 等待检查点超时或运行中取消调试 | Worker 检查单调时钟，到期后尝试限时 Halt，释放临时引用。超时产生的 Halt 永远不能算命中。无法确认状态时返回 `target_unknown`。源码步进复用现有中断计数器，并核对操作归属。 |
| CSV 录制到期或单独取消录制 | 只停止本次采样、排空队列和关闭文件，保持目标当前状态。丢样和提前中止的文件标为不完整。 |
| 断链或 GUI 接管 | 结束等待，撤销控制令牌和旧现场引用。保留原调用者可查询的历史操作结果，禁止旧任务恢复后向新连接写入。 |

## 5. 授权与数据边界

- 服务默认关闭。按 [Streamable HTTP 规范](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http#security--endpoint)校验 Origin，拒绝无效来源，并验证 Host 和每次请求的独立客户端凭据。原生客户端没有 Origin 时仍需认证。凭据只放在受保护的客户端配置或系统凭据存储中，不能作为工具参数、URL 或日志内容。
- GUI 分开授权观察、调试控制、烧录、CSV 录制和历史文件读取。一次授权可以覆盖多轮编译，绑定当前调用者、连接、允许的工作目录、板型、Flash 范围、次数和截止时间。烧录前显示权限范围，操作中始终可见。额度在提交写入前扣除。超过额度或到期后不再开始下一次操作。
- 构建目录中的程序可以改变目标板行为。只在可信工程和指定开发板上启用。首版不提供 shell、读任意文件、读写任意内存、SVD 写入、擦除整片或解锁工具。还要约束 DWARF 触发的隐式读取，包括 [GUI 源码打开](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/ui/debug_plugin/code.rs#L978)和[自动展开局部变量](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/probe/worker/snapshot.rs#L154)。无法限制时关闭对应的自动读取。
- 默认只返回相对源码位置、必要值和经过过滤的诊断信息。地址、64 位整数和句柄使用字符串。限制请求体、返回字节、帧数、变量深度和并发。审计记录只保留时间、来源别名、操作 ID、映像摘要、阶段和结果，避免复制原始栈、私密路径或设备序列号。

## 6. 推荐实施与验收

| 批次 | 工作 | 合入标准 |
| --- | --- | --- |
| 1 | 提取协调器、统一回执和状态版本，分离采集与调试。先接只读 session 和 inspect。 | 用模拟 Worker 交错 UI 与 MCP 回执，覆盖 GUI 不重绘、断链、插件暂停和人工接管。保持[原 GUI 停止测试](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/ui/debug_plugin/tests.rs#L500)通过，并验证独立调试不打开 CSV。 |
| 2 | 增加不可变映像、独占部署、检查点和断言。实现 run_check、result、cancel、release。 | 假时钟和事件回放覆盖即时命中、延迟命中、错误 PC、Fault、未知停因、重定位、迟到事件、超时、重复提交、复位失败和同路径覆盖。每个操作最多一次烧录，失败路径不得报告通过。 |
| 3 | 实现 CSV 录制和按时间窗口读取。 | 覆盖时间边界、缺失值、浮点精度、丢样、文件冲突、断链和取消。用两轮已知输入验证摘要与原始行一致，用户 Chart 日志保持原样。 |
| 4 | 在专用开发板上做双轮验收，再开放交互式步进。 | 第一轮故意得到错误值，GUI 与 Agent 的 PC、帧和变量一致。修改固件后覆盖原路径再构建，第二轮命中并通过。检查同地址用户断点、断链恢复、暂停接管、两轮 CSV 归属和临时断点清理。记录板型、探针类型、工具链、两次摘要及结果，不提交固件或设备标识。 |

### 本次基线验证

Windows GNU、Rust 1.100.1 下，`cargo build --release --locked --offline`、`cargo fmt --all -- --check` 通过。`cargo test --release --locked --offline` 通过 183 项，忽略 5 项，含 2 项慢测试、1 项需本地固件和 2 项需硬件的测试。`cargo clippy --release --locked --offline --all-targets` 报 10 条警告，主要涉及类型复杂度、冗余转换和初始化写法。没有启动 GUI、操作探针、烧录或运行 Ubuntu CI。

### 基线偏差

[Cargo.toml](../../Cargo.toml#L5) 声明 Rust 1.85，但本机 `cargo metadata` 显示锁定的 eframe、egui、egui_plot 均声明最低 1.92。应校准工具链并在 CI 验证最低版本。基线的 [README](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/README.md#L122) 和[架构说明](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/ARCHITECTURE.md#L199) 曾描述烧录会自动暂停采集。两处文档已按[回归测试](https://github.com/SuperLiaohy/MemRW3/blob/f01bb2a683aca864138d289d93970e62c1608063/src/app/flash.rs#L52) 修正。采集期间应拒绝烧录并保持采集状态。
