# MemRW3 架构

## 总览

MemRW3 是 Rust 2024 + eframe/egui 桌面程序。应用层协调用户操作、程序映像和采集。一个物理探针由一个 `ProbeWorker` 持有，连接、读写和调试都在该线程串行执行。

```text
ControlBar  ── ControlAction ──┐
                               ├─> MemRW3App ── ProbeWorkerHandle ──> ProbeWorker
Chart/Table/Debug ─ PluginAction┘       │      <──── ProbeEvent ──────┘
                                       ├─ ProgramState ──> dwarf::extract
                                       └─ AppSession ────> VariablePool
```

### 模块依赖与接口

| 模块 | 负责的状态和操作 | 边界 |
| --- | --- | --- |
| `model` | 标量类型、协议、连接状态、变量池、采集状态、调试请求与快照 | 独立于 GUI、DWARF 解析器与硬件库 |
| `dwarf` | 解析静态符号与源码行表，按符号路径查找地址 | 用 `model::ScalarType` 表示标量，返回与 UI 无关的模型 |
| `ui` | 输入草稿、窗口、图表、CSV 日志、插件展示与交互 | 控制栏接收 `ControlBarView`，返回 `ControlAction`。插件返回 `PluginAction`。变量树读取已解析的 `DwarfModel` |
| `app` | 校验操作、分派动作、提交映像和配置、接收事件并更新界面 | 只能通过 `ProbeWorkerHandle` 提交硬件操作，控制栏与插件不持有 `MemRW3App` |
| `probe` | 硬件库适配、采集计划、探针会话和调试引擎 | 对外返回 `ProbeEvent` 和采集数据。通知回调由应用层注入，Worker 无需 egui 上下文 |

`tests/module_boundaries.rs` 在测试时检查上述模块的直接依赖路径。探针队列类型、底层会话和槽位映射另由 Rust 模块可见性限制。

## 模块

```text
src/
├── main.rs
├── app/                       # 应用编排
│   ├── mod.rs                 # MemRW3App 结构与构造
│   ├── control.rs             # 控制栏只读视图与动作分派
│   ├── probe.rs               # 连接/复位、Worker 事件
│   ├── program.rs             # ELF 加载、程序代次和批量变量追踪
│   ├── acquisition.rs         # 采集启停、缓冲与采集计划提交
│   ├── actions.rs             # PluginAction 处理与 toast
│   ├── flash.rs               # 固件烧录
│   ├── shell.rs               # eframe::App 实现（根视图）
│   ├── config.rs              # 配置保存/加载
│   └── fonts.rs               # 系统中文字体加载
├── i18n.rs                    # 中英双语：Lang、全局当前语言、tr! 宏
├── dwarf/
│   ├── model.rs               # 不可变 arena DwarfModel、严格 SymbolPath 与地址追踪
│   └── extract/               # 静态变量 ELF/DWARF 解析（gimli 0.32 + object 0.38）
│       ├── mod.rs             # 入口、ELF 加载、预解析 CU 与源码行表
│       ├── cus.rs             # 编译单元扫描与类型/字段缓存
│       ├── variables.rs       # 变量/字段节点与静态成员构建
│       ├── resolve.rs         # DW_AT_encoding 驱动的类型解析（数组/结构体/指针/位域）
│       └── fields.rs          # 属性取值、成员偏移与基础类型映射
├── model/
│   ├── types.rs               # WireProtocol、ProbeSelector、RegisterWidth、ScalarType、VariableSpec
│   ├── source_path.rs         # 统一词法源码路径规范化与多前缀映射规则
│   ├── debug.rs               # 可跨线程的调试命令、DebugSettings、HaltReason 与快照 DTO
│   ├── register_io.rs         # SVD 寄存器请求、结果与完成请求追踪
│   ├── ring_buffer.rs         # Chart 有界无锁流缓冲
│   ├── state.rs               # AppSession、ConnectionState、Acquisition、ProbeSettings
│   └── variable_pool.rs       # 变量池、BindingId 句柄、读取类别和 seqlock LatestValue
├── probe/                     # 零 unsafe：外层 Session + 内层作用域 Core<'_>
│   ├── adapter.rs             # 芯片列表、probe-rs 类型转换
│   ├── acquisition.rs         # AcqPlan 槽位对齐、去重、采样与组装
│   ├── session.rs             # 连接、读写、烧录等硬件操作
│   └── worker/                # 命令循环、双模式调度和 DebugEngine
│       ├── mod.rs             # 命令/事件类型、异步 ListProbes 与作用域 Core 循环
│       ├── handle.rs          # 应用层可调用的方法与事件接收接口
│       ├── debug.rs           # 调试命令、单步执行与确定性 request_id 回执
│       ├── snapshot.rs        # 目标状态、Halt 快照与寄存器/局部变量刷新
│       ├── unwind.rs          # 停机快照和源码步进共用的栈展开与诊断处理
│       ├── breakpoints.rs     # 引用计数 HwBreakpointTable 与临时断点管理
│       ├── source_index.rs    # 统一 DWARF 可执行行索引与多段后缀路径归并
│       ├── source_step.rs     # 源码步进、DecodedInstruction 与中断屏蔽（DHCSR / PRIMASK）
│       ├── code.rs            # ELF 代码段加载、离线反汇编与行内反汇编
│       └── variables.rs       # 变量缓存展开、C++17/20 局部变量求值/写入与栈内存
└── ui/
    ├── control_bar.rs         # ControlBarView、ControlAction、设置弹窗
    ├── plugin.rs              # MemRWPlugin、PluginAction、VariableBinder 和上下文
    ├── dock.rs                # 停靠/独立窗口与插件暂停控制
    ├── native_dialog.rs       # RAII DialogParentGuard 原生对话框父窗口绑定
    ├── theme.rs               # 语义 Palette 与按需启停的 Linux 系统主题监听
    ├── variable_tree_state.rs # 与 DwarfModel 解耦的树展开/搜索/数组索引状态
    ├── composite_add_dialog.rs# 复合变量成员勾选与数组切片弹窗
    ├── chart_plugin/          # LegendId、安全 CSV、O(1) FFT 缓存与时域/频域视图
    ├── table_plugin/
    │   └── svd/               # CMSIS-SVD 解析、强类型 SvdAccess 与稀疏持久化
    ├── debug_plugin/          # 无别名断点匹配、设置弹窗与非破坏性工作区布局
    └── variable_tree_panel.rs # ELF 路径草稿和静态变量树
```

## 国际化（中英双语）

界面语言由 `src/i18n.rs` 的进程级 `Lang` 决定：默认简体中文，可在控制栏切换，
并随“保存配置”写入 JSON 的 `lang` 字段。
所有面向用户的文案在调用点双写，不维护 key 文件：

```rust
ui.button(tr!("采集", "Acquire"));
ui.label(tr!("已采集 {} 个变量", "Collected {} variables", count));
```

约定：

- `tr!` 的静态分支返回 `&'static str`，可直接用于要求 `'static` 的签名（例如
  `MemRWPlugin::title`），零分配；带参数时返回 `String`。
- 静态分支禁止出现 `{`：需要插值必须显式传参，漏传会被编译期断言拦下。
- 只翻译界面文案。egui `Id`、`from_id_salt`、JSON 键、`match` 模式、
  `contains` 判断、SVD/DWARF 名字、单位和协议名保持原样。
- 语言状态是进程级的，后台线程也可以直接使用 `tr!`；目前
  `probe/worker/` 等后台诊断消息仍是中文，属于后续工作。

## 插件边界

`src/app/shell.rs` 在每次 `App::logic` 中处理探针事件、采集队列和插件更新。主窗口最小化或被遮挡时，eframe 会跳过根窗口的 `App::ui`。此时应用继续注册 MCP、插件和变量树的原生窗口。每个窗口单独处理绘制和输入，恢复主窗口时沿用原窗口 ID。

`MemRW3App` 持有：

```rust
plugins: Vec<Box<dyn MemRWPlugin>>
```

默认顺序是 Chart、Table、Debug。插件每帧接收只读上下文。添加变量时，`VariableBinder` 提供查看变量和建立绑定两个操作。启停、解绑、重建采集槽位及硬件请求通过 `PluginAction` 提交。恢复配置时，插件只获得临时变量池的可变引用。

应用层按批次处理变量绑定、周期频率、读写、调试、计时器、缓存、界面和提示等动作。完整定义见 [PluginAction](src/ui/plugin.rs)。

应用层调用 `ProbeWorkerHandle` 的具名方法。只有探针模块内部能构造 `ProbeCommand`。写变量和写寄存器由同一个句柄分配写入编号，寄存器读取和调试保留调用方的请求编号。方法返回成功表示请求已入队，执行结果经 `ProbeEvent` 异步返回。

应用在分派前拒绝调试命令或入队失败时，通过 `on_debug_rejected` 解除对应的待处理请求。只有 Worker 可以更新快照的 `last_handled_request_id`。

停靠和弹出的插件统一由 `DockLayoutState::toggle_plugin_paused` 切换。它同时调用 `MemRWPlugin::on_enabled_changed` 并分派返回的动作。仅配置事务替换整组插件时重置暂停记录。

- **ChartPlugin**：暂停时停用所有曲线的 `Stream` `BindingId`（并丢弃未读流缓冲），安全刷盘并关闭活动 CSV 日志。每次录制采用独占新建，重名时为路径增加编号。恢复时重新启用 `Stream` 绑定，若期间发生时间戳重置则自动清空过期曲线历史。工具栏“清空”仅清空 Chart 内存曲线历史，不会截断 CSV 或清空 Table/SVD。
- **TablePlugin**：暂停时停用已勾选叶子的 `Latest` `BindingId` 并停止 SVD 轮询（保留用户勾选状态）；恢复时按原勾选状态恢复。
- **DebugPlugin**：暂停时停止 DebugEngine 状态轮询并卸载硬件断点，但不改变 MCU 当前运行/暂停状态。DebugPlugin 内的“暂停/继续”才对应 Core Halt/Run。

## 程序映像生命周期

`app::program::ProgramState` 持有已提交的 ELF 路径与代次。`VariableTreePanel` 只保存输入草稿和展示用的树。Debug 工具栏与变量树通过同一个 `PluginAction::LoadProgram` 进入应用层。

- `Symbols` 解析符号树，保留原监控变量地址。
- `Trace` 先在新模型中解析全部监控变量。缺失、歧义或不可读时，整批保留旧地址和旧映像。
- `Restore` 对临时配置池执行同样的追踪。空路径加空池表示清空程序。Worker 在切换时重置调试设置和断点，避免占用插件请求编号。

静态解析、所需追踪和命令入队全部成功后，应用层才提交路径、代次与变量更新。保存配置使用已提交的路径。同一文件重复加载也递增代次。Worker 在线程内单独加载 `probe_rs_debug::DebugInfo`，加载失败经 `ProgramLoaded` 报告。静态符号加载成功无法证明调试信息已就绪，也无法证明板上的映像与该文件一致。

同一 ELF 同时服务两个互不替代的模型：

- 原有 `dwarf::extract`：静态地址变量、结构体和数组，用于 Chart/Table。
- `probe-rs-debug`：源码行、源码断点、源码级步进、CFI unwind、栈帧和 locals。

更换 ELF 时，Worker 先卸载旧地址的硬件断点，再用逻辑断点重新解析和安装。
异步结果携带 `program_generation` 和 `revision`，App 不接受旧代结果。

## ProbeWorker

ProbeWorker 是普通阻塞线程，不依赖 async runtime。它持有：

```text
ProbeSession
DebugInfo
TargetState
逻辑/已安装断点表
StackFrame + VariableCache
Acquisition slots
```

循环调度顺序：

1. 每轮优先处理有限数量的控制命令，避免控制请求或采集任一方饥饿。
2. `DebugMode::Off` 关闭调试轮询。手动启动的 `Acquisition` 和 Agent 烧录验证后的 `Agent` 模式约每 50 ms 查询一次 `Core::status()`。
3. 全局采集开启后，Running/Sleeping 或尚未确定目标状态时，执行全速和到期的周期采集。
4. Halted 时停止 Stream。采集意图仍有效时，约每秒执行一次 Table Latest 读取。
5. 空闲时使用有超时的通道等待，不进行忙循环。
6. 暂停/空槽或读取失败时继续做链路健康检查；连续失败后断开并发事件。

连接、断开、Reset、烧录、slot 更新、Table/SVD 请求和 Debug 请求都在这个线程
执行。

`src/probe/` 不包含任何 `unsafe` 代码：`ProbeWorker` 外层持有 `Session`，连接期间在内层作用域借用 `&mut Core<'_>` 执行采集、调试与寄存器读写；需要独占 `Session`（如固件烧录、断开或链路错误恢复）时自然退出内层作用域，避免借用失效与悬垂指针风险。

### 目标状态和采集状态

目标状态独立于采集状态：

```rust
enum TargetState {
    Disconnected,
    Unknown,
    Running,
    Sleeping,
    Halted { reason: HaltReason },
    LockedUp,
}
```

`AppSession.connection` 区分断开、连接中、已连接、停采中、断开中和烧录中。烧录文件名和延迟重建槽位的标记只存在于烧录状态。断链后迟到的完成事件无法恢复连接。

`AppSession.acquisition` 用一个原子状态表达采集意图与实际运行状态。

| 状态 | `is_requested()` | `is_running()` | 允许的转换 |
| --- | --- | --- | --- |
| 停止 | false | false | `start(halted)` 根据目标状态进入采集中或暂挂 |
| 采集中 | true | true | 命中断点时 `suspend()`，手动停止或断链时 `stop()` |
| 暂挂 | true | false | 继续运行后 `resume()`，手动停止或断链时 `stop()` |

`resume()` 只对暂挂状态生效。命中断点保留采集请求，用户可直接结束采集。应用层与 Worker 均拒绝采集意图仍有效的烧录请求。烧录不会触发源码步进中断。

### 停止与控制权交接

1. 手动停止、开启 MCP 和交还 Agent 都调用 `MemRW3App::stop_acquisition`。应用先结束采集请求、清零采集率并通知所有插件 `on_acquisition_stopped`。即使插件被暂停或本帧不可见，也会完成日志刷盘和本地请求清理。
2. 应用发送 `StopAcquisition` 并进入 `StoppingAcquisition`。Worker 打断源码步进，依次处理先前的命令，退出本轮调试、卸载硬件断点并使停机数据失效。逻辑断点保留，停止动作本身不发送复位或继续运行命令。收到 `AcquisitionStopped` 后应用丢弃在途样本，再允许开始新一轮采集。断链时 Worker 和应用分别清理硬件与本地资源。
3. MCP 交接先预留控制权，`Preparing` 阶段禁止提交硬件作业。只有 Worker 完成清理并提交新快照，匹配本轮的 `Handoff` 才能授予控制权。用户接管会取消该次交接。掉线、交接丢失或断点清理失败都不会授权。清除失败的硬件地址保留至重试或断开连接。
4. `DebugSnapshot.mode` 标记调试归属。Agent 释放、用户接管、关闭服务或作业故障撤销控制权时，若仍有 `Agent` 调试，控制器保持 `Returning`，禁止新作业和 GUI 硬件操作。Worker 在安全边界调用与全局停止相同的清理流程，卸载断点、停止调试轮询、清除停机快照并保留 MCU 运行状态。`memrw_release` 等待清理确认。暂停的插件也通过 `on_debug_snapshot` 接收最终状态。
5. `src/automation/control.rs` 封装控制权切换和令牌轮换。主动释放与 GUI 接管共用 `return_control`，关闭服务和析构共用 `Server::request_stop`。应用在消费最终快照后完成服务回收。Agent 只能检查其控制期间由 Agent 调试产生的停机现场。
6. `src/probe/worker/debug.rs` 独占调试会话启停。通过 `activate_debug` 绑定调试归属、硬件容量和 Agent 读取范围，通过 `debug_stop` 卸载断点并调用 `finish_debug_stop` 清除会话。掉线或重连通过 `disconnect_debug` 清理离线状态。已烧录的映像和摘要可继续供 CSV 作业核验，不参与 GUI 权限判断。
7. 应用每帧通过 `hardware_access` 向停靠和弹出视图传递相同的访问状态。Agent 控制及交接期间不读取本机源码。交还完成后，源码视图和分栏视图立即恢复正常路径映射和读取，无需重载 ELF。未经用户映射的 UNC 路径不会自动访问。

## FullSpeed 与 Halt 调度

| 功能 | MCU Running/Sleeping | MCU Halted |
|---|---|---|
| Chart | 高频 Stream | 停止并保留最后画面 |
| Table 左侧 | 周期到期时读取或复用同轮全速值 | 采集意图有效时约 1 Hz Latest |
| Table 写入 | 插入采集轮次之间 | 立即排队执行 |
| SVD | 原频率调度 | 原频率调度 |
| 断点增删 | 短暂 halted access 后恢复 | 直接执行 |
| CPU registers/stack/locals | 不读取 | Halt 快照及按需展开 |
| Flash | Worker 独占 | Worker 独占 |

### 变量采集与数据交付

每个 `BindingId` 都保留自己的 `SamplingRequest`。采集需求 `SamplingDemand` 与数据交付方式 `DeliveryMode` 独立。

| 消费者 | 需求 | 交付方式 |
| --- | --- | --- |
| Chart | `FullSpeed` | `Stream`，同一变量的曲线共享一条有界队列 |
| Table 左侧 | `Periodic(hz)`，默认 10 Hz，可设 1–60 Hz | `Latest`，每个绑定独立保存最近样本、版本和单调时钟采样时间 |

`VariablePool` 按名称、地址、类型和大小复用变量。启用中的需求取最高档，全速优先，其次取最高周期频率。暂停、禁用、移除或改变频率后重新计算。无有效需求的变量不进入采集计划。每个绑定保留原请求，降档无需插件互相查询。仅在存在启用的 Stream 绑定时分配历史队列，最后一个 Stream 绑定停用时解除队列关联，防止旧计划的在途样本进入新曲线。

`PluginAction::SetPeriodicRate` 传递用户的频率变更。应用层按批次提交新的 `AcqPlan`。计划的常规执行不需要 UI 发送读命令，也无需锁住变量池。SVD 寄存器保留独立的请求批次与访问规则。

1. Worker 每轮选择全部全速映射和已到期的周期组。只有周期变量时，线程通过可中断的 `recv_timeout` 等待最近的采样、调试状态检查或链路检查截止时间。
2. 周期按单调时钟的绝对截止时间推进，错过多个周期时只采一次。同一 Table 绑定在独立周期读取和复用 Chart 之间切换时，计划会传递下一次到期时间，避免切档触发额外交付。与全速流并行时，大批同频变量分组错峰。仅周期采集时，同频变量合并唤醒。
3. 每轮按 32 位对齐地址复用物理读取。所有所需槽位读完后才组装和发布数据，失败的轮次不发布部分结果。跨槽位读取不能保证 MCU 在各次读取间没有更新内存。
4. 慢消费者在交付端按自己的周期取同轮样本，不再读板。Table 按版本更新显示，使用采样时间和版本增量估算实测供样率。控制栏 Hz 只统计成功的运行态采集轮次。
5. Halt 只向启用的 Latest 绑定发布数据，不写 Chart、FFT 和 CSV 所用的流队列。全局停止后两档变量采集均停止。

## DebugEngine

底层执行控制直接使用 `probe-rs 0.31`：

- `Core::halt/run/step/status`
- CPU register read
- `available_breakpoint_units`
- `set_hw_breakpoint/clear_hw_breakpoint`
- MemoryInterface 代码和栈读取

高层调试使用 [probe-rs-debug 0.31 本地补丁](vendor/probe-rs-debug/README.md)。

- `DebugInfo::get_source_location/get_breakpoint_location`
- `DebugRegisters::from_core`
- `DebugInfo::unwind`
- `VariableCache` 的局部变量懒加载

调试库按编译单元解析函数、变量和类型名，使用 `gimli` 的 `attr_string`、`die_ranges`、`attr_locations` 以及地址表处理 DWARF 4 和 5。寄存器、表达式求值和变量读取仍共用原有的内存访问策略。

`worker/unwind.rs` 为 GUI、MCP 和源码步进提供同一套展开策略，最多保留 64 帧。Cortex-M 按当前 RAM 区和主栈符号限制 CFA，校验保存寄存器的实际读区间。异常切换栈后重新判断范围。仅最内层物理帧可以在缺少 LR 保存规则时尝试使用现场 LR，Thumb 调用点需要通过映像检查。内联帧按原顺序保留，递归检测比较物理 PC 和 SP。

现场 LR 指向的直接调用若进入另一函数，调试库只接受该函数中的一跳 DWARF 5 或 GNU 尾调用记录。Worker 用映像中的无条件 Thumb `B` 或 `B.W` 核对目标入口和当前 PC 所在范围。通过后沿实际保存的返回地址继续，不合成被优化掉的帧。缺少证据或现场 LR 来自间接调用时停止展开。

展开结果将合法帧、结束原因、首个普通调用位置分别返回。到达栈顶正常结束，遇到无效地址、循环或读失败时保留可用帧并报告诊断。步过和步出只使用完整栈深，步出加速目标来自本次停机的同一次展开，跨异常或内联帧时不使用硬件返回断点。

源码步进由 Worker 自己控制，不使用 `probe-rs-debug::SteppingMode` 的运行等待：

- Step Into 在 DWARF 规范化文件路径或行号首次变化时停止；列号变化不算源码级前进。
- Step Over 在源位置变化且 unwind 调用栈深度不大于起始深度时停止，因此会跨过被调
  函数。
- Step Out 在 unwind 调用栈深度小于起始深度时停止。如果只解析到当前帧，则直接报告缺少调用者，避免执行到步进上限。
- Step Over 执行到与目标内存字节一致的直接调用指令（通过结构化 `DecodedInstruction` 解码）时，使用引用计数的 `HwBreakpointTable` 安装临时硬件断点运行到返回地址；Step Out 优先运行到 unwind 得到的调用者地址。没有空闲硬件断点或无法可靠确定地址时自动回退到 `Core::step()`。
- Fault、数据 watchpoint、软件断点、外部暂停或非预期硬件断点会立即结束源码步进，不会继续执行下一条指令。
- 源码步进期间暂时卸载用户硬件断点，结束后通过 `HwBreakpointTable` 恢复，避免目标指令同时命中用户 comparator 干扰单步停止原因。
- Cortex-M 源码步进默认依赖硬件 `DHCSR.C_MASKINTS`；可在 Debug 设置弹窗中按需开启“强制屏蔽 PRIMASK（兼容模式）”，以安全 bit-0 读改写屏蔽可屏蔽中断并在退出前恢复。

`ProbeWorkerHandle` 另持有不经过命令队列的原子按优先级计数 `StepInterruptState` 标志。手动打断、停止、Reset 和退出分级计数，停止采集、停止调试和断开共用停止级别；`single_step_source` 在每条硬件指令前后及加速运行期间检查标志。Worker 恢复中断状态、临时断点和用户断点后再处理队列中的命令，因此唯一 Session owner 约束不变，也不会从 UI 线程直接访问 Probe。

汇编由 Capstone 0.14 完成。支持 Thumb2、A32、A64、RV32 和 RV32C；Xtensa
当前返回不支持而不会导致 Worker panic。Cortex-M 的 Thumb 地址在比较 PC 和
断点时会清除 bit 0。

ELF 加载时同时缓存可执行代码段并生成离线反汇编，因此目标运行或尚未连接时也能
浏览汇编。Halt 快照优先使用匹配 PC 的 ELF 内容，只有 PC 不属于 ELF 代码段时才按
目标内存区域边界读取实时代码，避免不必要的 ARM 总线访问。

调试库按 DWARF 类型树还原 C/C++ 限定词、指针、引用和枚举，分别处理内存、寄存器和字节对齐的复合片段。Worker 对 C++ 标量和位域做第二阶段求值。两阶段共用 `Inspection`，Agent 读取受 RAM 分区限制。每帧的 `local_value_overrides` 同时保存求值结果和失败状态。Worker 汇总为 `VariableAvailability`，GUI 负责本地化，MCP 仅传递稳定的状态码和可用值。

### Halt 快照

Worker 仅在 `Running -> Halted`、Step 完成、切换栈帧或用户显式刷新时构建快照：

```text
DebugSnapshot
├── target_state / halt reason / PC
├── CPU registers
├── PC 附近汇编 + 源码定位
├── call frames
├── selected-frame locals
├── SP 附近原始栈内存
├── logical/resolved breakpoints
└── revision / program_generation / stop_id
```

局部变量不会进入 `VariablePool`。它们可能位于寄存器、CFA 相对内存、常量或
碎片位置，仅对当前 `stop_id` 有效。复合变量首次只展开有限深度，用户展开节点
时再发送 `ExpandVariable`。

GUI 只允许写入已成功求值、非只读且具有内存地址的标量或位域。UI 同时发送 `stop_id`、帧索引和变量引用。Worker 拒绝过期请求及 Agent 快照写入，提交前复用展示时的可写性检查。C++ 使用 `encode_cpp_scalar_write` 编码，其他语言通过 `Variable::update_value` 写入。写入后刷新变量缓存。

Debug 工作区底部拆分为局部变量和 CPU 寄存器两个可调整面板；右侧检查器只保留调用栈
和栈内存。中央编辑区支持源码、汇编以及二者并排模式。源码行内汇编通过独立的
`DebugCommand::DisassembleInline` 命令按需加载，UI 按 `(源码路径, 行号)` 隔离缓存 `InlineAsmEntry` 结果，不覆盖主反汇编视图也不扩大全局快照。

源码路径解析由 `src/model/source_path.rs`（统一词法规范化与多前缀 `SourcePathMappingRule`）和 Worker 侧 `SourceIndex`（仅允许 `>= 2` 段的唯一后缀归并，禁止单文件名合并）统一负责；UI 直接按规范化路径与 ISA 归一化地址匹配断点，不再做任何猜测性路径别名。

源码/汇编双向导航分别维护 source line 和 instruction address 滚动目标。新的 `stop_id`
将真实 PC 设置为汇编滚动目标；反汇编异步返回时再将源码请求解析到具体指令。滚动目标
只有在对应行实际渲染并居中后才清除，因此隐藏视图和 Split 模式不会丢失定位请求。

源码文件缓存为共享不可变行数组。源码行及已展开的行内汇编映射为固定高度虚拟行，只
渲染可见范围；DWARF 可执行行在 program generation 更新时构建路径／行号索引。
`DebugSnapshot.last_step_method` 记录最近一次实际采用的 `SingleStep` 或硬件断点加速，
并显示在 DebugBar 状态行；开始、继续、复位或更换程序时清空。

### 断点

配置保存 Debug 启动模式和逻辑断点：源码路径+行/列，或指令地址。连接和 ELF 更新时
只解析逻辑断点；DebugPlugin 启动后，以及已启动状态下的 Reset/烧录后才重新安装，
不保存 comparator 编号。

第一版只提供可移植的硬件指令断点。界面显示硬件容量、verified/unverified 和
具体错误。硬件槽用尽时不会伪装成安装成功。

“运行到光标”复用同一源码/地址解析器。若目标地址没有用户硬件断点，Worker
临时安装一个断点并运行；目标在该地址或其他原因暂停时立即清除临时断点，不将其
写入配置。

源码断点先按 DWARF 完整路径解析；若路径来自另一台构建机，则按规范化最长后缀
在工程源码清单中匹配。请求行不是可暂停行时，使用预建的 DWARF `is_stmt` 行索引
向后查找最多 32 行，并在 UI 中同时显示请求位置、实际解析位置和硬件地址。

## 静态变量与 SVD

原有职责保持不变：

- `dwarf::extract` 只接受可化简为绝对地址的静态变量位置。
- `VariablePool` 存储稳定地址和最多 8 字节的采样表示。
- Chart 负责流式历史、FFT 和 CSV。
- Table 负责静态变量树、写入和 CMSIS-SVD 外设寄存器。
- DebugPlugin 显示 CPU 寄存器和栈帧局部变量，SVD 由 Table 管理。

## 配置和失效规则

配置文件采用 **Config Schema v2**（`schema_version: 2`），包含 Probe 设置、MCP 端口与令牌、ELF 路径、界面语言、作者态 `VariablePool` 变量表以及各插件 payload：

- Chart 与 Table 的变量绑定通过 `pool_index` 指向顶层 `variables` 数组。Table 叶节点通过必填的 `sample_hz` 保存实际请求的采集频率。
- Table 的 SVD 配置采用稀疏持久化（仅保存勾选或非默认频率的寄存器），并在加载时延迟至事务提交后才启动后台解析线程。
- Debug payload 保存逻辑断点、多前缀源码路径映射规则、工作区布局、启动模式与 `DebugSettings`。
- 加载配置前必须停止采集并断开目标，且全流程采用事务式 staging：先完成 JSON 版本校验、插件重建、ELF 解析与符号地址追踪，全部成功后才原子提交（同时推进程序代次并重置插件暂停状态、Debug 快照与 SVD 缓存）。

以下事件会令 Halt 快照失效：Continue、停止 DebugPlugin、断开、Reset、烧录、更换
ELF。重新连接不会自动启动调试；用户选择 Attach 或 Reset 并启动后，Worker 才查询
硬件断点容量并安装逻辑断点。异步 UI 使用 `request_id` / `revision` / `program_generation` 确定性对账，防止过期结果覆盖新状态或命令被拒时永久锁死待决状态。

Agent 调试期间，读取停机数据受目标 RAM 分区约束。GUI 接管后重新附加时使用手动调试流程。GUI 显示具体展开诊断，`memrw_inspect` 查询 `frames` 时只额外返回 `unwind_incomplete` 标记。

## MCP 共享调试

[使用指南](docs/mcp/README.md)说明客户端接入和硬件边界。主窗口管理芯片和连接。`src/app/mcp.rs` 使用已连接的芯片名和内存分区创建会话。`src/ui/mcp.rs` 在独立的原生 viewport 中显示状态、服务地址、认证方式和操作日志。默认与最小窗口尺寸均为 400 × 450。服务启动前可修改本机端口，默认 8765。绑定失败时保留原采集和调试状态。关闭子窗口后服务继续运行。各窗口独立控制置顶。`src/linux_window.rs` 在混合桌面上探测 XWayland，使用原生 Wayland 时禁用应用内图钉。

MCP 窗口在服务启动前编辑端口和 Bearer Token，服务运行时锁定。`src/app/mcp.rs` 将验证过的配置交给 HTTP 服务，复制时优先读取运行中的令牌。配置以 `mcp.port` 和 `mcp.bearer_token` 明文保存。缺少整个 `mcp` 节时采用默认值，存在但无效时拒绝加载。服务关闭后，加载配置在插件和 ELF 恢复成功时一并应用 MCP 设置，不会自动启动服务。作业的 `state_token` 独立轮换。

1. `src/mcp/` 在独立 Tokio 运行时监听本机 HTTP，用 rmcp 发布 [tools.json](docs/mcp/tools.json)。请求通过 Host、Origin、Bearer、大小和并发检查后进入 `automation::Controller`。传输层不持有 GUI 或探针。
2. `src/automation/` 管理作业和取消信号，同时只执行一个硬件作业。保留最近 512 项结果，同 ID 同参数返回已有受理记录。提交和结束时都轮换状态令牌，已淘汰的原始请求无法再次执行。`files.rs` 校验 Agent 提供的绝对路径和文件类型。后台预检核对固件摘要、映像和符号，再通过 `ProbeWorkerHandle` 提交作业。HTTP 查询等待条件变量，GUI 仍是 `ProbeEvent` 队列的唯一消费者。作业在移交或执行中被丢弃时发布失败终态。
3. `src/probe/worker/automation.rs` 在已有 Session 中独占执行。从已连接目标取得 core 0 可访问的程序 Flash 和 RAM 分区，每次提交前再次检查目标、载荷和完整页及扇区。分区之间的空洞不可读写。载荷、静态符号、调试信息、源码行和反汇编来自同一份字节。通过 `ImageChanged` 更新 GUI 代次并重新追踪原绑定，未解析或类型不符时禁止采集和写入。写入结果未知时使旧映像失效。
4. 复位停机后重装用户源码断点，禁用原绝对地址断点。临时检查点复用引用计数表。Cortex-M 仅报告断点而不区分类型时，额外检查硬件比较器、目标非 BKPT 指令和 PC。普通未知停因不能判通过。只在本次命中后直接读 RAM。清理失败会覆盖成功结论。
5. 会话通过 `target_state` 表达 MCU 状态，通过同一次原子读取生成 GUI 采集的 `acquisition_requested` 和 `acquisition_running`。Worker 给 GUI 发布快照的同时更新控制器，MCP 只读查询无需 GUI 重绘。Agent 调试不启动 Chart、Table 或日志。接管取消后续动作，已提交烧录等到安全边界。交还时轮换状态令牌，连接和 Bearer Token 不变。断链或写入状态未知时禁止交还。Agent 释放、用户接管或关闭服务后，GUI 需先消费到 Worker 完成退出调试后发布的快照的 `revision`。由于 `ImageChanged` 在同一队列中先于快照到达，下一次采集会用已更新的地址。SVD 保留独立请求路径。
6. `src/automation/capture.rs` 在继续运行之前独占新建目标 CSV，按绝对截止时间采集，通过有界队列在专用线程写盘并计算 SHA-256。查询按路径读入有大小限制的文件，只有与当前会话中最近一次同路径录制摘要匹配的数据会关联固件和录制质量。文件 I/O 和统计都在控制器锁外完成。
7. `src/automation/log.rs` 维护最近 1024 条事件，排除凭据、完整文件路径和请求正文。窗口通过 `AgentStatus` 读取快照，日志滚动独立于采集和调试。密钥和控制状态不写入工程配置。

## 当前限制

- 当前使用 core 0；模型保留了向多核扩展的空间，但尚未提供核心选择器。
- 硬件断点数量取决于目标 MCU；没有通用软件断点和数据 watchpoint。
- 优化构建中的变量可能被优化掉，源码级步进可能跨行。
- Cortex-M 源码级 Step Into/Over/Out 默认依赖 `DHCSR.C_MASKINTS`，也可在 Debug 设置中启用兼容模式安全读改写 `PRIMASK` bit 0；NMI、Fault 和非 Cortex-M 架构仍可能影响落点。
- DebugPlugin 从 DWARF line program 构建工程源码树；构建机路径不可用时，可在 Debug 设置中配置一条或多条按优先级排序的 `DWARF 前缀 → 本机目录` 映射规则。
- 没有物理 Probe 时只能执行纯逻辑和 UI 测试，硬件功能需在目标板上验证。
