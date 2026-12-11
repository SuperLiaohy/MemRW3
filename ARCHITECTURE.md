# MemRW3 架构

## 总览

MemRW3 是 Rust 2024 + eframe/egui 桌面程序。Chart、Table 和 Debug 都实现
`MemRWPlugin`，但插件只管理 UI 状态并产生 `PluginAction`；所有硬件访问统一由
`ProbeWorker` 串行执行。

```text
ChartPlugin ── Stream demand ─┐
TablePlugin ── Latest/SVD ────┼─> MemRW3App ── ProbeCommand ──> ProbeWorker
DebugPlugin ── DebugCommand ──┘                                  │
                                                                  ├─ ProbeSession
ChartPlugin <── FrameData/RingBuffer <────────────────────────────┤
TablePlugin <── LatestValue/RegisterData <────────────────────────┤
DebugPlugin <── DebugSnapshot <───────────────────────────────────┘
```

关键约束：

- 一个物理 Probe 只有一个所有者：`ProbeWorker`。
- FullSpeed/Halt 是 Worker 的调度策略，不是线程所有权迁移。
- Chart 的流数据与 Table 的最新值完全分离。
- 静态变量继续由项目原有 DWARF 模型负责；栈帧和局部变量由
  `probe-rs-debug` 负责。
- DebugPlugin 不重复实现 SVD、静态变量、连接、复位或烧录。

## 模块

```text
src/
├── main.rs
├── app/                       # 应用编排
│   ├── mod.rs                 # MemRW3App 结构与构造
│   ├── probe.rs               # 连接/复位、Worker 事件
│   ├── acquisition.rs         # 采集控制、变量写入、槽位重建
│   ├── actions.rs             # PluginAction 处理与 toast
│   ├── flash.rs               # 固件烧录
│   ├── shell.rs               # eframe::App 实现（根视图）
│   ├── config.rs              # 配置保存/加载
│   └── fonts.rs               # 系统中文字体加载
├── i18n.rs                    # 中英双语：Lang、全局当前语言、tr! 宏
├── dwarf/
│   ├── model.rs               # 不可变 arena DwarfModel、严格 SymbolPath 与地址追踪
│   ├── extract/               # 静态变量 ELF/DWARF 解析（gimli 0.32 + object 0.38）
│   │   ├── mod.rs             # 入口、ELF 加载、预解析 CU 与源码行表
│   │   ├── cus.rs             # 编译单元扫描与类型/字段缓存
│   │   ├── variables.rs       # 变量/字段节点与静态成员构建
│   │   ├── resolve.rs         # DW_AT_encoding 驱动的类型解析（数组/结构体/指针/位域）
│   │   └── fields.rs          # 属性取值、成员偏移与基础类型映射
│   └── types.rs               # ExtendType（ScalarType 别名）与辅助方法
├── model/
│   ├── types.rs               # WireProtocol、ProbeSelector、RegisterWidth、ScalarType、VariableSpec
│   ├── source_path.rs         # 统一词法源码路径规范化与多前缀映射规则
│   ├── debug.rs               # 可跨线程的调试命令、DebugSettings、HaltReason 与快照 DTO
│   ├── register_io.rs         # SVD 寄存器请求、结果与完成请求追踪
│   ├── ring_buffer.rs         # Chart 有界无锁流缓冲
│   ├── state.rs               # AppSession 与预计算芯片搜索索引
│   └── variable_pool.rs       # 变量池、BindingId 句柄、读取类别和 seqlock LatestValue
├── probe/                     # 零 unsafe：外层 Session + 内层作用域 Core<'_>
│   ├── session.rs             # 唯一 probe-rs Session 的硬件原语、校验 AcqPlan 与槽位地址
│   └── worker/                # 命令循环、双模式调度和 DebugEngine
│       ├── mod.rs             # 命令/事件类型、异步 ListProbes 与作用域 Core 循环
│       ├── debug.rs           # 调试命令、单步执行与确定性 request_id 回执
│       ├── snapshot.rs        # 目标状态、Halt 快照与寄存器/局部变量刷新
│       ├── breakpoints.rs     # 引用计数 HwBreakpointTable 与临时断点管理
│       ├── source_index.rs    # 统一 DWARF 可执行行索引与多段后缀路径归并
│       ├── source_step.rs     # 源码步进、DecodedInstruction 与中断屏蔽（DHCSR / PRIMASK）
│       ├── code.rs            # ELF 代码段加载、离线反汇编与行内反汇编
│       └── variables.rs       # 变量缓存展开、C++17/20 局部变量求值/写入与栈内存
└── ui/
    ├── plugin.rs              # MemRWPlugin（含元数据）、PluginAction、上下文
    ├── dock.rs                # 停靠/独立窗口与插件暂停控制
    ├── native_dialog.rs       # RAII DialogParentGuard 原生对话框父窗口绑定
    ├── theme.rs               # 语义 Palette 与按需启停的 Linux 系统主题监听
    ├── variable_tree_state.rs # 与 DwarfModel 解耦的树展开/搜索/数组索引状态
    ├── composite_add_dialog.rs# 复合变量成员勾选与数组切片弹窗
    ├── chart_plugin/          # LegendId、安全 CSV、O(1) FFT 缓存与时域/频域视图
    ├── table_plugin/
    │   └── svd/               # CMSIS-SVD 解析、强类型 SvdAccess 与稀疏持久化
    ├── debug_plugin/          # 无别名断点匹配、设置弹窗与非破坏性工作区布局
    └── variable_tree_panel.rs # 共享 ELF 入口及静态变量树
```

## 国际化（中英双语）

界面语言由 `src/i18n.rs` 的进程级 `Lang` 决定：默认简体中文，可在控制栏切换，
并随“保存配置”写入 JSON 的 `lang` 字段（旧配置缺该字段时回退中文）。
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

`MemRW3App` 持有：

```rust
plugins: Vec<Box<dyn MemRWPlugin>>
```

默认顺序是 Chart、Table、Debug。插件每帧接收只读上下文；所有副作用通过
`PluginAction` 返回。硬件类动作包括：

```text
WriteVariable
ReadRegisters / WriteRegister
Debug(DebugCommand)
RebuildSlots
```

App 将硬件动作转换成 `ProbeCommand` 放入 Worker 队列，UI 线程不等待 Probe。
Worker 通过 `ProbeEvent` 返回连接、烧录、寄存器和调试结果。

所有插件都通过 `MemRWPlugin::on_enabled_changed` 接收 Dock 启停变化：

- **ChartPlugin**：暂停时停用所有曲线的 `Stream` `BindingId`（并丢弃未读流缓冲），安全刷盘并关闭活动 CSV 日志；恢复时重新启用 `Stream` 绑定，若期间发生时间戳重置则自动清空过期曲线历史。工具栏“清空”仅清空 Chart 内存曲线历史，不会截断 CSV 或清空 Table/SVD。
- **TablePlugin**：暂停时停用已勾选叶子的 `Latest` `BindingId` 并停止 SVD 轮询（保留用户勾选状态）；恢复时按原勾选状态恢复。
- **DebugPlugin**：暂停时停止 DebugEngine 状态轮询并卸载硬件断点，但不改变 MCU 当前运行/暂停状态。DebugPlugin 内的“暂停/继续”才对应 Core Halt/Run。

## 程序映像生命周期

`VariableTreePanel` 是 ELF 的共享加载入口，并维护：

```text
loaded_elf_path
program_generation
```

成功加载 ELF 后 generation 递增。App 将路径和 generation 发给 ProbeWorker；
Worker 在线程内部构建 `probe_rs_debug::DebugInfo`。`DebugInfo` 是 `!Send + !Sync`，
所以永远不会穿过线程边界。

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
2. 全局采集已经“开始”且 DebugPlugin 显式启动后，约每 50 ms 查询 `Core::status()`；
   仅连接 Probe 时不启动 DebugEngine，也不安装硬件断点。全局停止会停止 DebugEngine。
3. Running/Sleeping 时根据用户采集意图执行高速采集。
4. Halted 时停止 Stream，并约每秒执行一次 Table Latest 读取。
5. 空闲时使用有超时的通道等待，不进行忙循环。
6. 暂停/空槽或读取失败时继续做链路健康检查；连续失败后断开并发事件。

连接、断开、Reset、烧录、slot 更新、Table/SVD 请求和 Debug 请求都在这个线程
执行。旧的 `ProbeCell + Sync + acq_thread` 已移除。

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

`AppSession.acquisition_requested` 表示用户希望采集；`AppSession.running` 表示当前
实际正在产生 Stream 数据。断点命中时 Worker 只将 `running` 置 false，保留
`acquisition_requested`；Continue 后自动恢复。手动停止、断开或烧录会同时取消
采集意图。

## FullSpeed 与 Halt 调度

| 功能 | MCU Running/Sleeping | MCU Halted |
|---|---|---|
| Chart | 高频 Stream | 停止并保留最后画面 |
| Table 左侧 | 同轮读取并更新 Latest | 约 1 Hz Latest |
| Table 写入 | 插入采集轮次之间 | 立即排队执行 |
| SVD | 原频率调度 | 原频率调度 |
| 断点增删 | 短暂 halted access 后恢复 | 直接执行 |
| CPU registers/stack/locals | 不读取 | Halt 快照及按需展开 |
| Flash | Worker 独占 | Worker 独占 |

### Stream 与 Latest

`VariableReadClass`：

```text
Stream  -> Chart
Latest  -> Table
```

`PooledVariable` 通过显式 `BindingId` 句柄追踪每个插件的 `stream_readers`、`latest_readers` 以及总绑定数，确保重复启停或移除不会造成引用计数漂移。

FullSpeed 下，同一物理地址仍只读取一次：Stream 绑定写入 `RingBuffer`，Latest
绑定写入基于 seqlock 与 `cleared_before` 水印的原子 `LatestValue`。Halt 下只读取含 Latest 绑定的 slot，且绝不向
RingBuffer 写入，因此不会在 Chart、FFT 或 CSV 中制造调试暂停期间的低频数据。

## DebugEngine

底层执行控制直接使用 `probe-rs 0.31`：

- `Core::halt/run/step/status`
- CPU register read
- `available_breakpoint_units`
- `set_hw_breakpoint/clear_hw_breakpoint`
- MemoryInterface 代码和栈读取

高层调试使用 `probe-rs-debug 0.31`：

- `DebugInfo::get_source_location/get_breakpoint_location`
- `DebugRegisters::from_core`
- `DebugInfo::unwind`
- `VariableCache` 的局部变量懒加载

源码步进由 Worker 自己控制，不使用 `probe-rs-debug::SteppingMode` 的运行等待：

- Step Into 在 DWARF 规范化文件路径或行号首次变化时停止；列号变化不算源码级前进。
- Step Over 在源位置变化且 unwind 调用栈深度不大于起始深度时停止，因此会跨过被调
  函数。
- Step Out 在 unwind 调用栈深度小于起始深度时停止。
- Step Over 执行到与目标内存字节一致的直接调用指令（通过结构化 `DecodedInstruction` 解码）时，使用引用计数的 `HwBreakpointTable` 安装临时硬件断点运行到返回地址；Step Out 优先运行到 unwind 得到的调用者地址。没有空闲硬件断点或无法可靠确定地址时自动回退到 `Core::step()`。
- Fault、数据 watchpoint、软件断点、外部暂停或非预期硬件断点会立即结束源码步进，不会继续执行下一条指令。
- 源码步进期间暂时卸载用户硬件断点，结束后通过 `HwBreakpointTable` 恢复，避免目标指令同时命中用户 comparator 干扰单步停止原因。
- Cortex-M 源码步进默认依赖硬件 `DHCSR.C_MASKINTS`；可在 Debug 设置弹窗中按需开启“强制屏蔽 PRIMASK（兼容模式）”，以安全 bit-0 读改写屏蔽可屏蔽中断并在退出前恢复。

`ProbeWorkerHandle` 另持有不经过命令队列的原子按优先级计数 `StepInterruptState` 标志。Debug 手动打断、停止、断开、Reset 和退出各自独立计数；`single_step_source` 在每条硬件指令前后及加速运行期间检查标志。Worker 恢复中断状态、临时断点和用户断点后再处理队列中的命令，因此唯一 Session owner 约束不变，也不会从 UI 线程直接访问 Probe。

汇编由 Capstone 0.14 完成。支持 Thumb2、A32、A64、RV32 和 RV32C；Xtensa
当前返回不支持而不会导致 Worker panic。Cortex-M 的 Thumb 地址在比较 PC 和
断点时会清除 bit 0。

ELF 加载时同时缓存可执行代码段并生成离线反汇编，因此目标运行或尚未连接时也能
浏览汇编。Halt 快照优先使用匹配 PC 的 ELF 内容，只有 PC 不属于 ELF 代码段时才按
目标内存区域边界读取实时代码，避免不必要的 ARM 总线访问。

`probe-rs-debug 0.31` 会把 C++ 标记为未知语言，但仍能解析变量作用域、类型和
DWARF 位置。Worker 对 `DW_LANG_C_plus_plus*`（含 C++17 / C++20）变量做第二阶段求值与直接标量/位域写入，补充基础整数、浮点、布尔、字符、枚举、指针和位域值；结构体/数组继续使用其变量树懒加载，并按帧维护 `local_value_overrides` 保证同帧连续展开与修改一致。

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

可写局部变量只限 `VariableLocation::Address` 的标量。UI 发送的新值同时携带
`stop_id`、frame index 和 variable reference；Worker 拒绝过期请求，并通过
`Variable::update_value` 编码写入后刷新变量缓存。probe-rs-debug 将 C++ 标记为未知语言，
因此 Worker 写入 C++ 基础类型时临时按 C ABI 解析，完成后恢复原 DWARF 语言和类型元数据。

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
- DebugPlugin 只显示 CPU core registers 和 frame locals，不再提供 globals/SVD。

## 配置和失效规则

配置文件采用 **Config Schema v2**（`schema_version: 2`），包含 Probe 设置、ELF 路径、界面语言、作者态 `VariablePool` 变量表以及各插件 payload：

- Chart 与 Table 的变量绑定通过强引用 `pool_index` 指向顶层 `variables` 数组，不再重复保存易过期的名称/地址副本，也不再兼容 v1 旧格式（加载旧版或缺失 `schema_version` 的配置会给出明确版本错误）。
- Table 的 SVD 配置采用稀疏持久化（仅保存勾选或非默认频率的寄存器），并在加载时延迟至事务提交后才启动后台解析线程。
- Debug payload 保存逻辑断点、多前缀源码路径映射规则、工作区布局、启动模式与 `DebugSettings`。
- 加载配置前必须停止采集并断开目标，且全流程采用事务式 staging：先完成 JSON 版本校验、插件重建、ELF 解析与符号地址追踪，全部成功后才原子提交（同时重置插件暂停状态、Debug 快照、程序代次与 SVD 缓存）。

以下事件会令 Halt 快照失效：Continue、停止 DebugPlugin、断开、Reset、烧录、更换
ELF。重新连接不会自动启动调试；用户选择 Attach 或 Reset 并启动后，Worker 才查询
硬件断点容量并安装逻辑断点。异步 UI 使用 `request_id` / `revision` / `program_generation` 确定性对账，防止过期结果覆盖新状态或命令被拒时永久锁死待决状态。

## 当前限制

- 当前使用 core 0；模型保留了向多核扩展的空间，但尚未提供核心选择器。
- 硬件断点数量取决于目标 MCU；没有通用软件断点和数据 watchpoint。
- 优化构建中的变量可能被优化掉，源码级步进可能跨行。
- Cortex-M 源码级 Step Into/Over/Out 默认依赖 `DHCSR.C_MASKINTS`，也可在 Debug 设置中启用兼容模式安全读改写 `PRIMASK` bit 0；NMI、Fault 和非 Cortex-M 架构仍可能影响落点。
- DebugPlugin 从 DWARF line program 构建工程源码树；构建机路径不可用时，可在 Debug 设置中配置一条或多条按优先级排序的 `DWARF 前缀 → 本机目录` 映射规则。
- 没有物理 Probe 时只能执行纯逻辑和 UI 测试，硬件功能需在目标板上验证。
