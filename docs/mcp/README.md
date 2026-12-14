# MemRW3 MCP 使用指南

MemRW3 提供本机 Streamable HTTP 服务。Agent 在自己的环境中改代码、构建固件和管理文件。MemRW3 用主窗口已连接的探针执行烧录、校验、复位、断点检查及定时采样。GUI 和 Agent 共享同一份停机快照。[工具定义](tools.json)由服务直接加载。

## 用户操作

1. 在主窗口选择 MCU 和探针，连接目标。
2. 点击顶栏 **MCP**，在独立窗口设置 **监听端口** 和 **Bearer Token**，点击 **开启 MCP 服务**。监听成功后，程序会结束 GUI 采集，关闭 Chart 日志，退出随采集启动的调试并清理硬件断点。命中断点后可直接交接。
3. 在客户端填入窗口显示的地址，选择 **Bearer Token**。点击 **复制令牌**，将值放入客户端进程的环境变量 `MEMRW3_MCP_TOKEN`。令牌变化后，请更新该变量并让客户端重新加载。

**默认令牌 `memrw3-local-fixed` 是公开值。** 建议改为自行生成的随机值。输入框只填令牌本身，允许英文字母、数字和 `-._~+/`，末尾可加 `=`。不能留空或包含空格。点击 **显示** 可查看输入内容，点击 **恢复默认令牌** 可恢复公开值。服务运行时设置锁定，重开服务沿用当前值。

在主窗口点击 **保存**，JSON 会包含 `mcp.port` 和 `mcp.bearer_token`。**令牌以明文保存，请勿分享配置文件或将它提交到 Git。** 下次使用时，先关闭 MCP、停止采集并断开目标，在主窗口点击 **加载** 选择该文件。加载只恢复设置，不会启动服务。未加载配置或配置缺少整个 `mcp` 字段时使用默认值。

服务只监听本机 `127.0.0.1`，默认地址为 `http://127.0.0.1:8765/mcp`。启动前可输入 1–65535 的端口，窗口同步显示完整地址。端口被占用时，启动会失败，当前采集和调试不受影响。关闭服务后可修改端口或恢复默认值。

客户端每次请求发送 `Authorization: Bearer <令牌>`，Host 必须匹配实际监听地址和端口。不接受浏览器 Origin 或 URL 查询参数。

**在共享电脑上请更换默认令牌，仅把自定义令牌交给可信的本机客户端。** 持有令牌的客户端可以控制 MCU、读取固件和采样 CSV，并在 MemRW3 进程可写的目录创建 CSV。文件访问使用 MemRW3 的系统权限。**烧录会覆盖所涉及的完整 Flash 扇区，运行的固件可以控制板上外设。** 服务不提供 shell、目录浏览或任意地址读写。

独立窗口右上角图钉只控制此窗口。日志记录最近 1024 条操作，向上滚动可回看，回到底部或点击 **回到最新** 恢复跟随。点击日志区右上角的 **复制全部日志**，按时间顺序复制当前保留的所有记录，包括屏幕外的记录和被省略的长内容。也可以拖选文字后按 **Ctrl+C**，或右键选择 **复制整条日志**。关闭窗口仅隐藏界面，点击 **关闭服务** 才会停止监听。令牌泄露时请关闭服务并更换令牌，同时更新客户端和已保存的配置。

## Agent 工作流

| 步骤 | 工具 | 使用方式 |
| --- | --- | --- |
| 查看目标 | `memrw_session` | 传 `{}`。核对芯片，等待 `connected=true`、`preparing=false`、`control=true` 且 `operation` 为空 |
| 烧录并验证 | `memrw_run_check` | 提交映像绝对路径、摘要、源码行和整数断言 |
| 等待结果 | `memrw_result` | 传 `session_id`、`operation_id` 和可选的 `wait_ms`，每次最多等 5000 ms |
| 查看停机现场 | `memrw_inspect` | 传 `session_id`、`stop_ref` 和 `sections`。可选 `pc`、`frames`、`registers`、`variables`、`instructions` |
| 录制 CSV | `memrw_csv_start` | 指定新文件的绝对路径、静态 RAM 标量、采样周期和时长，随后查询结果 |
| 按窗口分析 | `memrw_csv_read` | 指定已有文件的绝对路径，获取原始行或统计量 |
| 取消作业 | `memrw_cancel` | 传会话和作业 ID。烧录已提交时返回 `deferred`，等写入和校验完成 |
| 交还调试 | `memrw_release` | 空闲时传 `session_id` 和最新 `state_token`，等待调试退出并清理断点，MCU 保持当时的运行或停机状态 |

交接中会返回 `preparing=true`，硬件作业暂不受理。等待交接完成后重新读取会话。用户接管会取消待完成的交接。`memrw_release` 若返回 `cleanup_pending`，请查询 `memrw_session`，等待 `takeover_pending=false`。若 `requires_restart=true`，请检查连接和调试状态后重开服务。

判断 MCU 是否运行请读取 `memrw_session.target_state`。例如 MCU 正在运行、GUI 未采集时，`target_state` 为 `"running"`，`acquisition_running` 为 `false`。`acquisition_requested` 表示 GUI 采集是否已开启，目标停机导致采集暂停时仍为 `true`。这两个采集字段不反映 MCP 的 CSV 作业进度，请用 `memrw_result` 查询作业。

`memrw_inspect` 请求 `frames` 时会返回 `unwind_incomplete`。值为 `true` 表示检测到展开错误或达到帧数上限，已解析的有效帧仍可使用。即使 `next_cursor` 为空，也不能据此判断最外层调用者。GUI 的调试警告中可查看具体原因。

每次提交新作业前重新调用 `memrw_session`，使用刚取得的 `session_id` 和 `state_token`，为每次有意执行的操作分配新的 `operation_id`。状态令牌由 Agent 自动取得，用户只配置 Bearer Token。

`accepted=true` 表示作业已受理。用原 ID 查询结果，状态为 `pending` 时继续等待。最近 512 个作业可查，同 ID 同参数不会重复执行。响应丢失时先查询原 ID。若结果未知、`flash=unknown` 或探针断链，停止自动写入并核对目标状态。

用户可随时从顶栏 **接管**。进行中的烧录先完成校验，后续硬件动作停止。接管后源码面板自动恢复本机文件读取。Agent 仍可查询历史作业和 CSV，无法读取 GUI 新产生的停机现场。在服务窗口点击 **交还 Agent 控制** 可复用当前连接和 Bearer Token。每次切换控制权都会退出原有调试、卸载硬件断点并使原 `stop_ref` 失效。Agent 释放、用户接管或关闭服务时，GUI 采集保持关闭。若 MCU 已停机，用户可在开启采集后选择附加（Attach）并继续运行。

## 构建与验证

Agent 用固件项目已有的工具构建带 DWARF 的小端 ARM 可执行 ELF/AXF，并计算文件的 SHA-256。以下 `memrw_run_check` 示例中的路径、行号、变量和摘要都要换成实际构建对应的值。

```json
{
  "session_id": "<session_id>",
  "state_token": "<state_token>",
  "operation_id": "check_001",
  "artifact": {
    "path": "D:/firmware/build/Debug/controller.elf",
    "sha256": "<64 位小写十六进制摘要>"
  },
  "checkpoint": { "path": "Core/Src/main.c", "line": 101 },
  "expect": { "symbol": "s_abc.a", "equals": "1" },
  "run_timeout_ms": 5000
}
```

- 所有文件路径均以运行 MemRW3 的主机为准。Windows 使用带盘符的绝对路径，Linux 使用如 `/home/dev/build/controller.axf` 的绝对路径。路径内不能含 `..` 分量或控制字符。Windows 不接受 UNC、设备名和备用数据流。读取只接受普通文件，文件本身不能是符号链接。
- 固件最大 64 MiB。预检、调试符号和烧录使用同一份字节。摘要不匹配时返回 `digest_mismatch`，不写入目标。Worker 复核 core 0 的程序 Flash 分区、全部受影响的页和扇区，并验证 RAM 读取范围。
- `checkpoint.path` 只用于匹配 DWARF 行表，可以是完整源码路径或唯一后缀。MemRW3 不会打开这个路径。行号必须唯一对应可执行地址。当前检查支持 Thumb-2 和静态 RAM 整数断言。
- 预检会核对 ELF 中实际分配的存储范围。链接器裁剪后残留的零基址变量及其下标和字段返回 `symbol_not_found`，即使目标的 RAM 从零开始。要监控真实的零地址对象，ELF 需保留匹配的数据符号。
- 匿名结构体和联合体的静态字段使用源码中的访问路径。例如 `state` 通过匿名联合体暴露 `raw` 与 `lo` 时，断言和 CSV 可直接使用 `state.raw` 与 `state.lo`。具名字段仍须逐层指定。
- C++ 类静态成员使用包含命名空间和类名的完整符号。未找到符号会返回 `symbol_not_found`，有多个匹配时会返回 `symbol_not_unique`。断言和 CSV 只接受受支持的静态标量，不会隐式跟随指针。
- `memrw_inspect` 的 `variables` 读取当前停机快照，支持 C++ 引用、`this` 和位域。目标内存读取始终受 RAM 范围限制。空指针和函数指针没有解引用子项。缺失的优化片段和范围外的目标不能当作零值使用。
- 在同一快照内，使用 `reference` 和 `parent_reference` 关联父子变量，顶层变量的 `parent_reference` 为 0。只有当前快照已捕获子项时，`has_children` 才为 `true`。子项可能位于后续页，请沿 `next_cursor` 读取。匿名聚合、非虚基类和数组的结构体元素可随父对象展开。空基类不再提示展开。C++ 成员指针暂不解码，类型显示为 `<unknown>`，状态为 `unsupported`。
- `instructions` 使用当前停机现场的指令窗口。已定位 PC 时，窗口保留最多四条前序指令，默认第一页可见 PC。使用较小的 `limit` 时按 `next_cursor` 继续读取。已知函数范围时，只解码包含 PC 的连续区间。
- 多维局部数组按父子引用逐层展开。读取 `matrix[1][2]` 时，先找 `matrix` 的子项 `__1`，再找该行的子项 `__2`。无法确定布局或超过展开上限时返回 `unsupported`。
- 读取 `variables` 时先检查 `availability`。`available` 的 `value` 为显示字符串，包括空指针 `"NULL"`。其余状态的 `value` 均为 JSON `null`。`optimized_out` 表示 DWARF 明确缺失值片段，`unavailable` 表示当前停机点无法取得值，`unsupported` 表示尚不支持该类型或位置表达式，`read_error` 表示读取失败或被 RAM 范围检查拒绝。父节点缺少位置时可返回 `unavailable`，子项各自带有状态。浮点局部变量的非有限值使用字符串 `inf`、`-inf`、`NaN`。
- `passed` 和 `failed` 都表示在指定硬件断点实际读到了变量。只有值不相等才会给出 `failed`。其他断点、暂停、超时和读失败不能证明断言成立。通过结果的 `stop.ref` 和 `memrw_inspect` 查看现场后，Agent 可以修改代码、重新构建并提交下一轮。

## 录制与调参

先确认当前连接的固件已由 MCP 烧录并校验。Agent 自行创建输出目录，指定尚不存在的文件。下面的 `memrw_csv_start` 从刚才的停机现场继续执行，每 20 ms 采样一次，录制 5 秒。

```json
{
  "session_id": "<session_id>",
  "state_token": "<state_token>",
  "operation_id": "capture_001",
  "output_path": "D:/measurements/baseline.csv",
  "start_mode": "resume",
  "stop_ref": "<stop_ref>",
  "symbols": ["ctrl.error", "ctrl.output"],
  "duration_ms": 5000,
  "interval_us": 20000
}
```

目标已运行时使用 `running` 并省略 `stop_ref`。文件以独占方式新建，重名返回 `file_exists`，父目录不存在返回 `output_directory_not_found`。文件创建在恢复运行之前完成。录制结束或取消时不会额外停机。单次录制支持 1–16 个静态 RAM 标量，最长 600 秒、最多 25 万行和 100 万个单元格。

从 `memrw_result` 取得 `csv.path` 和 `csv.sha256`。只有状态为 `recorded` 时录制才完整。检查漏周期、丢行和缺值计数。使用 `memrw_csv_read` 比较不同构建在相同输入、相同时间窗口内的误差和波动。

```json
{
  "path": "D:/measurements/baseline.csv",
  "mode": "summary",
  "columns": ["ctrl.error"],
  "start_ms": 1000,
  "end_ms": 5000
}
```

- 窗口按毫秒取左闭右开区间。统计覆盖整个窗口，包括有效值数、缺值数、极值、均值和 RMS。对比前检查 `actual_hz`、`max_gap_us` 和 `warnings`。设定的采样周期受探针和主机调度影响。
- `mode="rows"` 返回微秒时间戳和按列排序的值，按 `next_offset` 继续翻页。超出 JSON 安全整数范围的值用十进制字符串表示。每次读取返回文件的 `sha256`，跨页比较前核对摘要。
- 路径和文件摘要与当前会话最近一次同路径录制相符时，结果带有对应的 `artifact_sha256`，质量为 `complete` 或 `partial`，时间从录制开始计算。
- 已关闭的 Chart CSV 也可直接按路径读取。未找到匹配记录、文件已修改或服务已重启时，质量为 `unverified`，首行时间归零。文件需以 `timestamp` 秒数为首列，其他列为数值或空值，时间单调不减。单文件最大 32 MiB、25 万行、100 万个数值单元格。每次查询最多选择 16 列。
