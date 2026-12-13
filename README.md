# MemRW3 — 嵌入式内存读写与变量监控工具

基于 Rust + egui + probe-rs 的实时嵌入式 MCU 变量监控工具。通过 DWARF 调试信息解析 ELF 文件中的变量树，连接调试探针（CMSIS-DAP / ST-Link / J-Link）后实时采集变量数据，以时域曲线和 FFT 频谱图可视化显示，同时支持变量读写、CSV 日志、配置保存/加载。

## 特性

- **DWARF 变量树**: 解析 ELF 文件中的 DWARF 2/3/4/5 调试信息，自动构建变量树（结构体、数组、嵌套类型），支持跨编译单元类型引用
- **实时数据采集**: 单一 ProbeWorker 硬件线程串行调度，连接期间复用 Core handle，有界 lock-free ring buffer 数据传递，采集槽位数组跨轮复用
- **时域图表**: 多曲线叠加，自动/固定坐标轴，切换到其他插件后仍持续摄取与记录数据；可在当前视图点数低于自定义临界值时标注采样点，隐藏曲线不参与统计；图例按 Plot 右边界对齐
- **FFT 频谱分析**: 自包含 Radix-2 FFT（零外部依赖），4 种窗函数（Rectangular/Hann/Hamming/Blackman），可配置取样点数（4~65536，从数据末尾取），多曲线频谱叠加，频率游标追踪
- **滚轮缩放**: 时域 + 频域均支持 X / Y / Both 三模式滚轮缩放，手动模式下锚定视图中心
- **变量读写**: Table 面板支持按变量的标量类型写入（u8~u64, i8~i64, f32, f64），带范围校验
- **树形变量表**: Table 可递归添加结构体并完整展开数组，父子勾选独立控制实际采集
- **SVD 寄存器读写**: Table 右侧后台加载 CMSIS-SVD；寄存器可独立勾选、按 1–30 Hz 批量读取，并按访问权限写入
- **固件烧录**: Control Bar 直接烧录并校验 ELF/AXF、HEX、BIN 或 UF2，完成后自动复位目标
- **CSV 日志**: Chart 每次录制新建文件，记录时间戳和各曲线的采样值
- **插件化界面** 支持 Chart、Table、Statistics 和 Debug。宿主按能力分发变量、采样帧和调试快照。详见 [V2 架构图](docs/target_arch.drawio) 和 [插件接入说明](ARCHITECTURE.md#增加一个插件)
- **实时统计** 查看每个变量的有效样本数、最小值、最大值和均值，支持独立清空、暂停和弹出
- **IDE 风格调试**: DebugPlugin 支持目标暂停/继续、单指令与源码级步入/步过/步出、源码和地址硬件断点、CPU 寄存器、源码/汇编联动、调用栈、原始栈内存及局部变量懒加载
- **单一 ProbeWorker** 在一个硬件线程上串行执行。每个安全点先处理可执行的 Debug 请求，再逐个轮转处理普通请求。Chart 和 Statistics 全速订阅，Table 按设定周期更新，目标停机时保留约 1 Hz 的 Latest 采集
- **插件独立暂停**: 每个插件标题栏可单独暂停更新和交互，当前画面和已打开的变量树保持不变，不影响其他插件
- **变量树独立窗口**: DWARF 变量树可从 Bottom Sheet 弹出为原生窗口，并可一键 Pop in 回对应插件；再次点击打开时保持当前 Pop out 状态
- **统一主题**: 默认使用浅色；App 背景、Activity Bar、控制栏、Dock、BottomSheet、状态提示和 Dialog 使用统一 palette，并可切换深色、浅色或跟随系统（含 Ubuntu/GNOME 回退检测）
- **采集状态提示**: 顶栏区分已停止、采集中和已暂挂，停机时仍可结束采集
- **断开数据保留** 断开 Probe 只停止采集并释放连接，Chart、Table、Statistics 与 SVD 保留最后一次显示值
- **物理断链检测**: 采集、空槽及暂停状态都会检测 Probe/Core 链路；连续失败后自动断开并显示 Toast
- **中英双语界面**: 控制栏支持运行时切换简体中文/英文界面，语言偏好随配置文件保存
- **配置保存与加载** JSON 文件记录 Probe 配置、变量池、各插件设置、ELF 路径和界面语言。Chart、Table 和 Statistics 分别保存图例、表格条目和统计变量选择
- **多探针支持**: CMSIS-DAP / ST-Link / J-Link，SWD / JTAG 协议，可调速度 100-20000 kHz
- **跨平台**: Linux / macOS / Windows

## 依赖

### 系统依赖

**Linux (Ubuntu/Debian)**:
```bash
sudo apt install build-essential cmake pkg-config libudev-dev libusb-1.0-0-dev
# 可选: 中文字体
sudo apt install fonts-noto-cjk
```

**macOS**:
```bash
brew install cmake pkg-config libusb
```

**Windows**: 无需额外系统依赖。

### Rust 工具链

Rust 1.85+ (edition 2024):

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```

### Crate 依赖

| Crate | 版本 | 用途 |
|-------|------|------|
| eframe | 0.34 | GUI 框架 (egui + 平台后端) |
| egui_plot | 0.35 | 时域/频域图表绘制 |
| egui_ltreeview | 0.7 | DWARF 变量树视图 |
| egui-notify | 0.22 | Toast 通知 |
| fontdb / ttf-parser | 0.24 / 0.25 | 系统字体发现、TTC face 选择与中文字形校验 |
| probe-rs | 0.31 | MCU 调试探针连接与采集 |
| probe-rs-debug | 0.31 + [本地补丁](vendor/probe-rs-debug/README.md) | 源码断点、源码级步进、调用栈和局部变量求值 |
| capstone | 0.14 | ARM/Thumb/AArch64/RISC-V 反汇编 |
| crossbeam-queue | 0.3 | 有界 lock-free 采集环形队列 |
| gimli | 0.31 | DWARF 调试信息解析 |
| object | 0.36 | ELF 文件解析 |
| rfd | 0.15 | 系统文件对话框 |
| serde / serde_json | 1 | 配置序列化 |
| svd-parser | 0.14 | CMSIS-SVD 解析、数组与 derivedFrom 展开 |
| anyhow | 1.0 | 错误处理 |
| rmcp / axum / tokio | 3.13 / 0.8 / 1 | 本机 MCP 服务 |
| sha2 / csv | 0.10 / 1.4 | 固件及录制文件的摘要、CSV 编解码 |

## 编译

```bash
# 克隆仓库
git clone <repo-url>
cd MemRW3

# Debug 编译
cargo build

# Release 编译 (推荐)
cargo build --release

# 运行
cargo run --release
```

Release 模式下生成的二进制在 `target/release/MemRW3`。

## 使用方法

### 1. 启动

```bash
cargo run --release
```

启动后窗口 1280×720，左侧是从窗口顶部贯穿到底部的 VS Code 风格 Activity Bar，点击图标可切换 Chart、Table、Statistics 和 Debug。控制栏和当前插件内容都位于右侧区域；插件可通过右上角 **Pop out** 弹出为原生操作系统窗口，再通过 **Pop in** 回到主界面。插件已 Pop out 时，点击主窗口 Activity Bar 图标会先显示确认对话框，避免误触返回。主窗口最小化时，已弹出的插件、变量树和 MCP 服务窗口仍可单独使用。

### 2. 加载 ELF 文件

从 Chart、Table 或 Statistics 面板打开变量树，底部面板会出现在按钮所在窗口；插件 Pop out 后不会回到主窗口显示：
- 在 **ELF 文件** 输入框中输入固件路径，或点击 **浏览** 选择文件
- 点击 **加载** 解析 DWARF 调试信息
- 展开左侧 DWARF 变量树，选择变量后在右侧查看/编辑属性
- 点击 **追踪** 重新加载符号，批量更新所有监控变量的地址。任一变量解析失败时，保留原有地址和上次成功加载的映像
- 保存配置时使用上次成功加载的 ELF 路径。修改输入框后请先点击 **加载** 或 **追踪**

### 3. 连接 MCU

- 首次启动时 MCU 为空。点击主窗口控制栏 **选择 MCU**，在列表里选定型号并设置协议（SWD/JTAG）和速度。加载配置会恢复已保存的型号。
- 点击 **连接** 通过调试探针连接目标设备

### 3.1 烧录固件

- 连接目标并停止全局采集后，点击控制栏 **烧录**，选择 ELF/AXF、HEX、BIN 或 UF2 文件
- 命中断点后可以直接点击顶栏 **停止**。待调试退出、硬件断点清除后即可烧录，无需先运行 MCU
- 确认目标芯片与文件后开始烧录，界面显示烧录状态。更新固件后请加载对应的符号文件，已有监控变量可用 **追踪** 更新地址
- BIN 文件自动使用目标芯片的启动 Flash 基址；写入后执行校验并复位目标

### 4. 添加监控变量

在变量树中选择节点：
- 右侧显示 **Basic** 属性（只读 DWARF 原始信息）和 **Extend** 属性（可编辑）
- 在 **Add** 区域配置曲线名/颜色 → 点击 **添加到 Chart**
- 或配置显示名 → 点击 **添加到 Table**
- 在统计面板选择 **+ 添加变量**，双击可读标量，或点击 **添加到统计**
- Table 支持直接添加结构体或数组；结构体递归显示字段，数组会物化全部元素

### 5. 开始采集

- 点击控制栏 **▶ 开始** 启动实时采集。目标已停机时显示 **已暂挂**，可在 Debug 中附加并继续运行
- 点击 **停止** 会结束采集和随采集启动的调试，并关闭 Chart 的 CSV。调试面板中的 **暂停** 会保留采集请求和当前 CSV，继续运行后恢复采样
- Chart 面板显示时域曲线，Table 面板显示最新读取值
- Table 叶节点默认勾选；取消勾选后该绑定不再请求采集，父节点可批量切换全部后代
- Table 左侧每个叶节点的 **采集率** 可设为 1–60 Hz，默认 10 Hz。悬停可查看共享方式、最近实测供样率和样本距今时间。配置文件使用 `sample_hz` 保存每个叶节点的采集率
- Chart 和 Statistics 按全速订阅，同一变量只采一份。Table 按设定周期取用共享样本。最后一个全速订阅停用后，变量回到仍启用的 Table 条目中最高的采集率。全部停用时停止读取该变量
- 仅有 Table 变量时，采集线程在两次到期之间等待，修改设置可唤醒线程。**延迟** 滑块控制全速采集轮次之间的额外等待时间，0 表示不额外等待
- 设置值是目标频率，实际频率受探针速度、变量数量和调试操作影响。控制栏的 Hz 统计每秒完成的采集轮次，单个条目的实际供样率以该条目的提示为准

### 5.1 实时统计

在左侧选择 **Σ 统计**。统计从收到第一批样本开始，跳过 NaN 和无穷值。样本数、最小值、最大值和均值按变量累计。暂停面板或 MCU 停机时保留已有结果，恢复后继续累计。

**清空统计** 只重置统计面板。清空 Chart 也不会改变 Statistics 的计数和均值。配置文件只保存订阅列表，重新加载后从空统计开始。

### 6. FFT 频谱分析

- 点击工具栏 **📊 FFT** 按钮开启频谱视图
- 视图上下分屏: 上方时域图 (55%) + 下方 FFT 频谱图 (45%)
- FFT 图表头部可配置:
  - **窗函数**: Rectangular / Hann / Hamming / Blackman
  - **取样点数**: 4 ~ 65536 (从数据末尾取)
  - **缩放模式**: X / Y / Both (滚轮缩放轴选择)
- 所有可见曲线各自计算 FFT，叠加显示，颜色与图例一致
- FFT 自动忽略暂停前的非连续数据段，并将采样抖动线性重采样到均匀时间网格
- 单边幅度谱按窗函数相干增益归一化，DC 与 Nyquist 频点不会错误翻倍
- 鼠标悬停频谱图显示频率游标
- 时域图与 FFT 的游标浮窗会自动翻转并裁剪在各自 Plot 范围内

### 7. 滚轮缩放

- 时域图和 FFT 图均支持独立滚轮缩放模式
- 工具栏 **缩放: X Y Both** 控制时域图; FFT 图表头 **缩放: X Y Both** 控制 FFT 图
- Both: 标准双轴缩放；X/Y: 单轴缩放
- 时域图缩放自动关闭 auto-scroll，双击恢复

### 8. 变量写入

- Table 左侧变量树的 **写入** 列输入数值
- 按变量类型自动校验范围（例如 u8 的范围为 0–255）
- 点击 **写** 按钮执行写入

### 8.1 浏览 SVD 寄存器

- 在 Table 右侧点击 **加载 SVD**，选择 `.svd` 或 `.xml` 文件
- 展开外设和寄存器查看绝对地址、位宽、访问权限、复位值与字段位范围
- 搜索框输入顶层外设名称后按 Enter 生效；搜索不会自动展开，可用 **全部折叠** 一键收起
- 寄存器默认不读取；勾选可读寄存器并设置 1–30 Hz 刷新率后，同一帧到期项会合并为一次 Probe 请求
- SVD 标题栏实时显示全部已勾选寄存器数量，不受搜索和折叠状态影响
- 展开可写寄存器可输入十六进制或十进制值；只读寄存器不显示写入控件

### 9. CSV 日志

- 在 Chart 的 **CSV** 菜单中选择输出路径。每次开始采集时新建文件并写入表头，随后按帧追加采样值
- 全局停止、暂停 Chart、断开连接或将正在采集的会话交给 Agent 时，Chart 立即停止接收新帧，后台写完队列后关闭文件。队列满或写盘失败时会提示文件可能不完整，交接期间发生错误会取消本次授权
- 再次录制时若文件已存在，Chart 依次尝试 `data-1.csv`、`data-2.csv` 等同目录文件名。录制期间菜单显示实际路径。Agent 的 CSV 使用指定的绝对路径，重名时返回错误

### 10. Debug 调试

- 先通过任一变量树入口加载与目标固件匹配、包含 DWARF 信息的 ELF；Debug 面板也提供同一个共享入口
- 手动调试时先点击顶栏 **开始**，再在 Debug 面板选择 `Attach`（保持目标当前状态）或 `Reset`（复位并暂停），点击 **启动**。顶栏 **停止** 会退出本轮调试，保留逻辑断点，下次启动时重新安装
- 每个插件 都有统一的“暂停插件/启用插件”按钮。暂停 DebugPlugin 会停止调试状态轮询并卸载硬件断点，但不会擅自改变 MCU 当前运行/暂停状态；重新启用后需要手动再次启动
- Debug 面板会从 DWARF 自动生成工程源码目录树；若 ELF 记录的是构建机路径，可选择本机源码根目录进行映射
- 工程树会自动合并连续的单子目录路径，例如 `/home/liaohy/User/...` 显示为一个目录节点
- 调试工作区采用可拖动的左侧工程/断点、中间源码/汇编、右侧调用栈/栈内存和底部左右分栏布局；底部左侧为局部变量、右侧为寄存器，分隔比例可拖动并随配置保存
- 全局主题禁用控件 hover/active/open 的外扩绘制；页签、工程文件、断点、调用栈、源码行和汇编行全部使用固定背景/描边的稳定选择控件。滚动区使用不会在悬浮时变宽的实体滚动条
- 工程树支持按文件名或完整路径筛选；点击断点列表项可直接定位到对应源码行或汇编地址
- 源码编辑区使用多缓冲区标签；从工程树、调用栈、断点或汇编打开的文件会保留独立标签，可切换和关闭
- ELF 信息栏同时提供后退、前进、选中源码行跳转汇编以及源码/汇编并排显示工具按钮；按钮使用程序绘制图标，不依赖字体 glyph
- 工具栏同时提供汇编→源码反向跳转；源码/汇编双向跳转都会把目标行滚动到视图中央，Split 模式下只移动对应半栏而不退出并排模式
- 连接目标后可在运行状态下添加源码行断点或指令地址断点；双击源码或汇编行可添加/移除断点
- 断点面板只显示硬件容量和已有断点；新增断点统一通过源码/汇编双击或 `F9`
- 源码断点支持规范化路径、构建路径后缀匹配，并会从空行/注释行向后查找最近的可执行行；断点列表显示最终解析行和硬件地址
- 命中断点或点击“暂停”后，Chart 高频流自动停止，Debug 面板刷新 PC、CPU 寄存器、汇编、调用栈、原始栈内存和当前栈帧局部变量
- 支持 DWARF 4 和 Clang 常用的 DWARF 5 索引名称、作用域和位置列表。编译器已删除或未提供有效位置的变量仍可能不可用
- Cortex-M 到达已知栈顶后正常结束展开。调用栈不完整时仍可检查已恢复的帧，但会暂停依赖栈深的源码步过和步出。没有调用者时无法步出
- 支持单指令、源码级步入、步过和步出；源码步过遇到已验证的直接调用时使用临时硬件断点跨过函数，源码步出优先运行到 unwind 得到的调用者地址，无法可靠加速时自动回退到硬件 single-step。每一步只按 DWARF 规范化文件路径和行号判断源码是否前进，不把同一行的列号变化误判为完成；Fault、watchpoint、软件断点和外部暂停会立即结束步进
- Cortex-M 源码步进默认依赖 `DHCSR.C_MASKINTS`。需要额外屏蔽可屏蔽中断时，可在 Debug 设置中开启 PRIMASK 选项。步进结束后恢复原位，NMI 和 Fault 仍可能改变落点
- Cortex-M 叶子函数经尾调用进入时，同时核对 DWARF 调用记录和 Thumb 跳转指令。验证通过后，调用栈和步出使用实际保留的调用帧
- GUI 和 MCP 使用同一套 C/C++ 局部变量求值逻辑，支持寄存器和内存中的指针、指针数组、C++ 引用、`this`、枚举和位域。按声明区分指针及所指对象的限定词，如 `const int32_t *volatile`。空指针显示 `NULL`，函数指针显示地址，两者均不展开
- 对编译器用 `DW_OP_piece` 分散存放的数据，支持按字节拼装并只读查看。局部变量面板按界面语言提示已被优化、当前值不可用、暂不支持或读取失败，MCP 通过 `availability` 返回对应状态
- 暂停时可直接编辑具有内存地址的标量局部变量并按 Enter 或“写”提交；请求携带 stop/frame/reference 防止旧栈帧写入，C++ 基础类型按 C ABI 编码写入并回读刷新
- 寄存器视图固定名称列并让值列占满检查器剩余宽度，窄窗口中也不会只挤在左侧
- 可执行源码行提供 `+/-` 展开按钮，按需反汇编并缓存该行对应指令；多个已展开行可以同时保留
- 复合局部变量的摘要会折叠换行和连续空白，在一行中截断显示；展开按钮使用可靠的 `+/-`
- 源码视图提供轻量级 C/C++/Rust 词法高亮，包括关键字、基础类型、数字、字符串、字符、注释和预处理指令；行号和当前执行行使用独立颜色
- 源码视图按可见行虚拟化渲染，断点、DWARF 可执行行查询、词法高亮和行内汇编只处理当前滚动区域，避免大文件滚动时遍历全部源码行
- 源码行汇编与局部变量的展开控件使用固定 16×16 Painter 图标；展开/收起只切换框内竖线，不改变按钮宽高或触发布局重排
- 汇编视图以 ELF 代码段离线反汇编为常驻内容；只有 PC 不属于 ELF 代码段时才读取目标代码内存。栈读取按目标 RAM 边界逐字进行，局部读取失败作为非致命警告处理
- 单击源码行或汇编指令可移动调试光标；目标暂停时可“运行到光标”，临时断点命中或提前暂停后会自动清理
- 常用快捷键：`F5` 继续、`F6` 暂停、`F9` 切换光标断点、`F10` 源码步过、`F11` 源码步入、`Shift+F11` 源码步出；正在编辑文本时不会触发调试快捷键
- DebugBar 在调试命令等待期间提供手动打断按钮；源码 single-step 循环逐指令检查独立中断标志，可退出因屏蔽中断而无法完成的 Delay/等待循环。全局 Reset 使用更高优先级中断标志，先终止步进再执行复位
- DebugBar 状态行显示最近一次实际采用的步进方式：硬件断点加速或 `SingleStep`；临时硬件断点不可用并回退时显示 `SingleStep`
- Step、运行到光标或断点暂停产生新 stop 时，汇编视图会自动选中真实 PC 并滚动到中央；尚未打开汇编视图时会保留滚动目标，切换后再定位
- 保留采集请求的 Halt 期间，Table 左侧变量以约 1 Hz 更新且不写入 Chart/CSV/FFT 数据流；Table 写入和 SVD 读写仍通过同一 ProbeWorker 正常执行
- 点击“继续”后，如果进入断点前正在采集，Chart 高频采集会自动恢复

当前仅使用 core 0。断点为目标硬件断点，数量由 MCU 决定；优化构建中的局部变量可能显示为不可用或已优化掉。Xtensa 暂不支持汇编显示。

### 窗口置顶

主窗口、独立插件窗口、变量树和 MCP 窗口各有独立的图钉。点击可在置顶和普通层级之间切换。

Linux 使用 X11 时，窗口管理器决定是否接受置顶请求。Wayland 桌面同时提供可连接的 XWayland 时，MemRW3 默认用 XWayland 启动所有窗口。若需要保留原生 Wayland，可在启动时设置 `MEMRW3_WINDOW_BACKEND=wayland`。当前 [winit 的原生 Wayland 后端](https://github.com/rust-windowing/winit/blob/v0.30.13/src/platform_impl/linux/wayland/window/mod.rs) 忽略窗口层级请求，因此该模式下图钉禁用，可尝试桌面窗口菜单的置顶功能。

### 11. MCP 共享调试

1. 在主窗口选择并连接 MCU。
2. 点击顶栏 **MCP**，在独立窗口中设置本机监听端口（默认 `8765`）和自定义 Bearer Token，点击 **开启 MCP 服务**。
3. 将窗口显示的地址填入客户端，选择 **Bearer Token**，把复制的令牌设置为客户端环境变量 `MEMRW3_MCP_TOKEN`。

**默认令牌 `memrw3-local-fixed` 为公开值，建议改用自定义随机令牌。** 主窗口的 **保存** 会把端口和令牌写入 JSON，令牌以明文保存，请妥善保管。下次连接前点击 **加载** 可恢复设置。令牌更换后需同步更新客户端环境变量。

Agent 使用自己的构建工具，按绝对路径提交 ELF/AXF 和 SHA-256，指定源码检查点和 RAM 断言。也可以指定 CSV 录制路径，按时间窗口读取采样值。**烧录会覆盖涉及的完整 Flash 扇区。** 持有令牌的本机客户端可访问 MemRW3 进程有权限读取的固件、采样 CSV，并在可写目录新建 CSV。只向可信客户端提供随机令牌。

开启服务或交还控制时，若 GUI 正在采集，程序会先停止采集、关闭 Chart 日志并退出这轮调试。看到 **等待 Agent 调用** 或 **Agent 空闲** 后即可提交作业。Agent 释放控制权、用户接管或关闭服务时，程序退出 Agent 调试并清理硬件断点。MCU 保持运行或停机状态。GUI 重新获得控制权后可直接浏览已加载映像的本机源码，无需重载 ELF 或关闭 MCP 服务。如果要继续调试已停机的 MCU，开启采集后在 Debug 面板选择附加（Attach）。

关闭独立窗口后服务继续运行。可在顶栏接管调试，或在 MCP 窗口关闭服务。详见 [MCP 使用指南](docs/mcp/README.md) 和 [工具定义](docs/mcp/tools.json)。

## 项目结构

```
src/
├── main.rs              # 入口
├── mcp/                 # MCP Streamable HTTP、认证与工具注册
├── automation/          # 调试会话、作业、映像预检、停机查询和 CSV
├── app/                 # 主 App 编排
│   ├── mod.rs           # MemRW3App 结构与构造
│   ├── service.rs       # 会话事务、权限与回执校验
│   ├── probe.rs         # 连接/复位、Worker 事件
│   ├── control.rs       # 控制栏视图和动作处理
│   ├── program.rs       # ELF 加载和批量变量追踪
│   ├── acquisition.rs   # 采集启停、缓冲与采集计划提交
│   ├── actions.rs       # PluginAction 处理与 toast
│   ├── flash.rs         # 固件烧录
│   ├── shell.rs         # eframe::App 根视图
│   ├── config.rs        # 配置保存/加载
│   └── fonts.rs         # 系统中文字体加载
├── i18n.rs              # 中英双语切换与 tr! 宏
├── dwarf/
│   ├── mod.rs           # DWARF 模块入口
│   ├── model.rs         # DwarfModel、SymbolPath 和地址解析
│   └── extract/
│       ├── mod.rs       # ELF 加载与源码行表
│       ├── cus.rs       # 编译单元扫描
│       ├── variables.rs # 变量/字段节点构建
│       ├── resolve.rs   # 类型解析
│       ├── fields.rs    # 属性取值、成员偏移、基础类型映射
│       └── tests.rs
├── model/
│   ├── debug.rs         # 调试命令、目标状态、断点/栈/局部变量/汇编快照 DTO
│   ├── mod.rs           # Model 模块入口
│   ├── register_io.rs   # SVD 寄存器批量读请求/结果 DTO
│   ├── state.rs         # AppSession、采集与连接状态
│   ├── types.rs         # ScalarType、VariableSpec、协议和探针选择器
│   ├── variable_pool.rs # VariablePool (Vec + HashMap)
│   └── ring_buffer.rs   # 有界 lock-free 环形队列
├── probe/
│   ├── mod.rs
│   ├── adapter.rs       # probe-rs 类型转换
│   ├── acquisition.rs   # 槽位去重、读取与组装
│   ├── session.rs       # 连接、读写与烧录
│   └── worker/          # 唯一 Session owner；运行/暂停双调度策略和调试引擎
│       ├── mod.rs       # 命令/事件类型与主循环
│       ├── handle.rs    # ProbeWorkerHandle 对外接口
│       ├── scheduler.rs # 事务边界与 Debug 优先调度
│       ├── debug.rs     # 调试命令、步进
│       ├── snapshot.rs  # 目标状态与 Halt 快照
│       ├── breakpoints.rs # 断点安装/解析
│       ├── source_step.rs # 源码步进与路径解析
│       ├── code.rs      # ELF 代码段与反汇编
│       ├── variables.rs # 变量展开/C++ 局部变量/栈内存
│       └── tests.rs
└── ui/
    ├── mod.rs           # UI 模块入口
    ├── control_bar.rs   # 控制栏
    ├── dock.rs          # VS Code 风格左侧插件栏 + 原生 OS 窗口 pop-out/pop-in
    ├── builtins.rs     # 内置插件注册和服务授权
    ├── plugin.rs       # 面板、可选能力、类型化请求与只读数据
    ├── host.rs         # 实例、绑定、帧分发与回执
    ├── statistics_plugin/ # 实时统计
    ├── debug_plugin/    # IDE 风格调试插件
    │   ├── mod.rs       # 插件状态与调试接口
    │   ├── toolbar.rs   # 工具栏、调试图标与通用选择控件
    │   ├── navigator.rs # 导航器、断点面板、调用栈、工程树
    │   ├── code.rs      # 源码/汇编视图、语法高亮与行布局
    │   ├── inspector.rs # 寄存器、栈内存、局部变量
    │   ├── navigation.rs # 源码导航与快捷键
    │   ├── source_paths.rs # 源码路径规范化与工程树构建
    │   ├── workspace.rs # 分栏布局
    │   └── tests.rs
    ├── theme.rs         # 统一 palette + egui Visuals/WidgetVisuals 配置
    ├── vari_tree.rs     # DWARF 变量树
    ├── vari_properties.rs # 属性面板
    ├── variable_tree_panel.rs # 按 viewport 路由的变量树覆盖层
    ├── chart_plugin/
    │   ├── legend.rs    # ChartLegend
    │   ├── fft.rs        # FFT 频谱计算 (自包含)
    │   ├── line_dialog.rs # 曲线属性 Dialog
    │   └── panel/
    │       ├── mod.rs     # 插件状态、配置与 Plugin 实现
    │       ├── render.rs  # 工具栏、图表面板与配色
    │       ├── td_view.rs # 时域曲线与图例叠加
    │       ├── fft_view.rs # 频谱视图与缩放按钮
    │       ├── data.rs    # 采样入库、CSV 日志、缩放/游标计算
    │       └── tests.rs
    └── table_plugin/
        ├── panel.rs     # 左侧树形变量表 + 双面板布局
        ├── tree.rs      # 结构体/数组节点、勾选和持久化
        ├── svd_panel/
        │   ├── mod.rs      # 面板状态、SVD 加载任务与读取节流
        │   ├── render.rs   # 外设/寄存器树与写入 UI
        │   ├── register.rs # 读取调度、数值解析与访问校验
        │   └── tests.rs
        └── svd/
            └── mod.rs   # CMSIS-SVD 解析与轻量寄存器树
```

## 许可证

MIT
