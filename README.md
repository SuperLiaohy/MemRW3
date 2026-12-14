# MemRW3

用一支调试探针，在同一个桌面窗口里看 MCU 波形、修改变量、查外设寄存器、打断点。固件里不需要加串口打印或专用采集代码。要让 Agent 参与调试，可以开启本机 MCP 服务，共用已经连接的探针。

**[操作说明](docs/USAGE.md)** · [MCP 接入与请求示例](docs/mcp/README.md) · [下载发布版本](https://github.com/SuperLiaohy/MemRW3/releases)

## 第一次使用

准备调试探针、已供电的目标板，以及与板上程序一致、带 DWARF 的 ELF 或 AXF。按系统下载对应的发布包。

- **Windows** 解压 `MemRW3-windows-x86_64.zip`，启动 `MemRW3.exe`。
- **Linux** 在下载目录执行 `tar -xzf MemRW3-linux-x86_64.tar.gz` 解压并保留执行权限，然后运行 `./MemRW3`。

1. 在顶栏点 **选择 MCU**，选芯片型号、探针、通信协议和速度，再点 **连接**。首次启动时芯片型号为空。
2. 点 **Chart → + 添加变量**，在变量树中浏览并加载 ELF 或 AXF。选一个运行中会变化的全局变量，点 **添加到 Chart**。
3. 点顶栏 **开始**。看到曲线后，切到 **Table** 添加同一个变量，或者去 **Debug** 选择 **Attach** 并点 **启动调试**。
4. 用完点顶栏 **停止**，再断开连接。点 **保存** 可以下次复用这套设置。配置文件中可能包含明文 MCP 令牌，请勿公开。

**加载 ELF 只更新调试信息。** 需要换板上的程序时，请先看[烧录与重新编译](docs/USAGE.md#flash)。首次试用不需要烧录。

## 目前能做什么

| 入口 | 支持 | 使用边界 |
| --- | --- | --- |
| Chart | 全速波形、多曲线、FFT、录制 CSV | 取样速度受探针和负载影响，不保证等间隔 |
| Table | 周期观测、结构体和数组、标量写入、CMSIS-SVD | 固定地址监控，局部变量在 Debug 查看 |
| Debug | 源码及汇编断点、单步、调用栈、寄存器、栈内存、局部变量 | 当前使用 core 0，依赖硬件断点和编译器提供的调试信息 |
| 烧录 | ELF、AXF、Intel HEX、BIN、UF2 | BIN 使用芯片启动 Flash 基址 |
| MCP | Agent 提交固件、运行到检查点、验证、查看停机现场、录制与查询 CSV | 只监听本机。当前检查流程面向 Thumb-2，构建由 Agent 完成 |

[支持范围与已知限制](docs/USAGE.md#support)列出了探针、编译器、变量类型和暂未支持的功能。需要排查连接失败、单步卡住或变量找不到时，可直接看[常见问题](docs/USAGE.md#faq)。

## 从源码构建

使用 Rust stable 1.92 或更新版本，保留仓库的 `vendor/` 目录和 `Cargo.lock`。Windows 可使用 MSVC 工具链和 C++ 生成工具，也可使用已配好 MinGW-w64 的 GNU 工具链。Ubuntu 或 Debian 先安装系统依赖。

```bash
sudo apt install build-essential cmake pkg-config libudev-dev libusb-1.0-0-dev
```

在仓库根目录执行以下命令。默认测试会使用本机回环网络，连接真机和依赖外部固件的用例默认跳过。

```bash
cargo fmt --all -- --check
cargo build --release --locked
cargo test --release --locked
```

本地构建的程序位于 `target/release/`。[GitHub Actions](https://github.com/SuperLiaohy/MemRW3/actions/workflows/rust.yml) 在测试通过后分别为 Windows 和 Linux 打包程序、操作说明和许可文件。打开对应的工作流运行记录，在 **Artifacts** 中下载。

开发者可查阅[架构说明](https://github.com/SuperLiaohy/MemRW3/blob/master/docs/architecture/ARCHITECTURE.md)和 [probe-rs-debug 补丁及回放测试](https://github.com/SuperLiaohy/MemRW3/blob/master/vendor/probe-rs-debug/README.md)。

## 许可

MemRW3 使用 [MIT 许可证](LICENSE)。仓库内的 probe-rs-debug 保留[上游版权及许可声明](vendor/probe-rs-debug/LICENSE-MIT)。其他依赖遵循各自的许可证。
