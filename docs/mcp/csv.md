# 用 CSV 比较调参前后的表现

这是[共享调试会话设计](README.md)的扩展提案。[工具契约](tools.json)新增 `memrw_csv_start` 和 `memrw_csv_read`，沿用 `memrw_result` 与 `memrw_cancel`。普通调试不产生文件。只有显式请求录制才会创建 CSV。

## 比较两轮跟踪误差

假设测试固件每轮都重放同一段输入，`ctrl.error` 是固件计算的目标值减反馈值。先用 `memrw_run_check` 在重放开始前确认初始化成功。保存本轮参数和构建摘要，调用 `memrw_session` 取得新状态令牌。下面的文件名、句柄和数值均为示例。

### 1. 设置文件并录制 5 秒

将以下参数传给 `memrw_csv_start`。服务先准备文件和采样计划，再从指定停机现场继续。目标已经运行时可用 `start_mode="running"` 并省略 `stop_ref`。

```json
{
  "session_id": "session_demo",
  "state_token": "version_18",
  "operation_id": "record_001",
  "file_name": "baseline_001.csv",
  "symbols": ["ctrl.target", "ctrl.feedback", "ctrl.error", "ctrl.output"],
  "duration_ms": 5000,
  "interval_us": 10000,
  "start_mode": "resume",
  "stop_ref": "stop_demo_18"
}
```

受理后用 `session_id` 和 `operation_id` 查询 `memrw_result`，直到退出 `pending`。录制到期仅停止记录，目标保持运行。下例中 `flash=not_started` 表示本次录制没有烧录。摘要标识上一条部署操作已验证的映像。

```json
{
  "operation_id": "record_001",
  "status": "recorded",
  "phase": "capture",
  "flash": "not_started",
  "artifact_sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
  "generation": "8",
  "csv": {
    "csv_id": "csv_baseline",
    "file_name": "baseline_001.csv",
    "rows": 500,
    "elapsed_us": 5000000,
    "dropped_rows": 0,
    "missed_intervals": 0,
    "missing_values": 0
  }
}
```

### 2. 跳过启动过程，读取第 1 秒到第 5 秒的摘要

向 `memrw_csv_read` 传入左闭右开的时间窗口。服务对整个窗口统计，便于 Agent 先筛选候选参数。

```json
{
  "csv_id": "csv_baseline",
  "mode": "summary",
  "columns": ["ctrl.error"],
  "start_ms": 1000,
  "end_ms": 5000
}
```

```json
{
  "csv_id": "csv_baseline",
  "mode": "summary",
  "quality": "complete",
  "window_rows": 400,
  "actual_hz": 100,
  "max_gap_us": 10000,
  "columns": ["ctrl.error"],
  "stats": [
    { "count": 400, "missing": 0, "min": -2, "max": 2, "mean": 0, "rms": 2 }
  ],
  "warnings": []
}
```

这个例子中，正负误差抵消后均值为零，均方根误差仍为 2。若只看均值会漏掉波动。

### 3. 回看原始值

同一工具切换为 `rows`，检查 20 ms 内的目标值、反馈值和误差。分页时保持文件、区间和列顺序不变，把返回的 `next_offset` 用作下一页的 `offset`，直到它为 `null`。

```json
{
  "csv_id": "csv_baseline",
  "mode": "rows",
  "columns": ["ctrl.target", "ctrl.feedback", "ctrl.error"],
  "start_ms": 1000,
  "end_ms": 1020,
  "limit": 200
}
```

```json
{
  "csv_id": "csv_baseline",
  "mode": "rows",
  "quality": "complete",
  "window_rows": 2,
  "actual_hz": 100,
  "max_gap_us": 10000,
  "columns": ["ctrl.target", "ctrl.feedback", "ctrl.error"],
  "rows": [
    { "t_us": 1000000, "values": [100, 98, 2] },
    { "t_us": 1010000, "values": [100, 102, -2] }
  ],
  "next_offset": null,
  "warnings": []
}
```

### 4. 让下一轮有可比性

修改参数、构建和部署后，使用同一输入、检查点、采样变量、间隔、时长和统计窗口，换用新操作 ID 与 `candidate_002.csv`。保留两次映像摘要和 CSV 引用。下表假设两次采样质量都合格。

| 指标 | 基线 | 候选 |
| --- | ---: | ---: |
| 误差 RMS | 2.0 | 1.2 |
| 误差绝对峰值 | 2.0 | 3.5 |

候选的 RMS 降低了 40%，峰值却增大了 75%。如果验收条件要求绝对峰值不超过 3，应保留基线，查看峰值附近的输入、反馈和输出后再调参。`recorded` 只说明录制完成，算法是否达标由事先约定的指标决定。

## 文件与采样约定

- **文件归属**　GUI 授权本地输出目录。仅接受单个 CSV 文件名，拒绝保留设备名、目录和路径跳转。用独占新建方式避免覆盖，文件已存在返回 `file_exists`。不修改 Chart 的 `log_file`。同一个操作 ID 重试复用原回执。只向授权调用者发放 `csv_id`，可跨映像回看，授权撤销或 GUI 关闭后失效。文件留在用户选定的目录。
- **已有文件**　允许用户在 GUI 选择已关闭的 Chart CSV 并授权只读。对选定文件建立不可变快照，在 `memrw_session` 中返回引用。读取工具只接受引用。按 CSV 引号规则解析 `timestamp` 和曲线名，处理引号、逗号、换行与空单元。重名列无法唯一选择时返回 `ambiguous_column`。已有日志可能经[六位小数舍入](../../src/ui/chart_plugin/panel/data.rs#L172)，无法推断丢样数，标为 `unverified`。
- **开始条件**　要求目标映像身份已验证、控制权有效、无冲突作业或 GUI 全局采集。解析 1 至 16 个唯一静态 RAM 整数或浮点标量，检查实际对齐读取区间也在授权范围。限制预计采样数和文件大小。若 `resume` 的停机引用过期、创建文件或准备计划失败，禁止继续目标。`running` 仅观察已运行目标。录制期间阻止烧录、换映像、复位计时器和竞争采集，保留人工接管。
- **采样通路**　复用 [AcqPlan](../../src/probe/acquisition.rs) 的槽位去重与同轮组装。Worker 每轮向独立有界队列提交一整行，由文件线程写盘。不要重复读取硬件，也不要与 [GUI](../../src/app/shell.rs) 争抢同一个流缓冲。多变量共享本轮开始时间，但探针按顺序读内存，字段可能跨越固件更新周期。需要严格同步时应在固件中发布带序号的快照。
- **时钟与精度**　以开始观察或发出继续请求时的主机单调时钟为零点，按绝对期限调度，跳过错过的周期并计数。记录实际轮次开始时间，禁止用目标周期补造样本。CSV 第一列为秒单位的 `timestamp`，保留微秒，其余列按 `symbols` 排列。整数用精确十进制，浮点用可往返文本。缺失及非有限值留空并计数。新 CSV 的时间原点为录制开始，旧 Chart 文件按首个有效时间戳归零，时间倒退要求分段后再读。
- **结束与异常**　到期、取消、断链、断点命中或接管时停止入队，排空队列并检查刷盘和关闭结果，再发布引用。计时结束或单独取消录制均不额外 Halt。不得自动越过断点。队列溢出计入 `dropped_rows`，错过计划周期计入 `missed_intervals`，无效单元计入 `missing_values`。只有完整录满、至少一行且三项均为零才返回 `recorded`。提前中止或数据缺失返回 `inconclusive`，用户取消返回 `cancelled`，写盘失败返回 `error`。能安全封存的残缺文件允许诊断读取，标为 `partial`。

## 读取与验收约定

- 请求必须满足 `0 ≤ start_ms < end_ms`，选取 `start_ms × 1000 ≤ t_us < end_ms × 1000` 的行。缺省列为所有信号，超过 16 列时要求选列。未知列报错。结果按请求列序返回，原始行按时间及文件顺序稳定分页，每页最多 1000 行，同时受响应字节上限约束。空窗口返回零行并提示，超出录制范围时标明覆盖不足。
- 每列的 `count` 只含有效值，`missing` 统计窗口中该列为空的行。两者之和等于 `window_rows`。没有有效值时各统计量均为 `null`。原始数据中的缺失值也是 `null`。64 位整数和对应极值用十进制字符串。均值和 RMS 按有效样本等权计算，RMS 为平方均值的平方根。仅当输入列是误差时，这一数值才是跟踪 RMSE。
- `actual_hz` 用窗口内首末样本间隔计算，等于 `(window_rows - 1) × 10⁶ / (last_us - first_us)`。`max_gap_us` 是相邻行时间差的最大值。少于两行时两者均为 `null`，首末时间相同时频率为 `null`。时间抖动大时不能把样本均值当作时间加权均值。质量不足、输入条件不同或窗口覆盖不完整时，先重新采集再比较。
- 契约测试检查参数与响应形状。实现阶段另用模拟时钟验证相邻窗口无重复、跨页统计一致、浮点及大整数往返、同名文件保护、稀疏 Chart 数据、队列溢出、断点提前命中、取消与磁盘写入失败。真机对比时记录实际频率和最大采样间隔。
