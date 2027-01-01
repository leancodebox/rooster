# Rooster

本地常驻进程和定时任务管理器。Rust 后端提供 SQLite 持久化、进程组管理和 HTTP API，React 控制台嵌入可执行文件。macOS 菜单栏版使用 AppKit 和系统通知。

## 独立测试空间

在 macOS 上执行 `./macos/sandbox.sh`，然后打开 `.local-test/Rooster Test.app`。菜单栏显示橙色 Rooster 图标和「测试」字样，控制台为 [测试空间](http://127.0.0.1:19191)。测试包使用独立应用标识，只读写应用旁边的 `data/` 作为任务数据目录，端口被占用时直接退出。不要将测试包移到其他目录。重建前先退出测试应用并移走旧测试包，保留数据目录。

测试空间隔离数据库、日志、锁和监听端口。命令仍以当前用户身份在本机执行，仍可访问本机文件和网络。请勿导入启用中的隧道或重复运行生产服务。

## 从旧版切换

**如果当前连接依赖 Rooster 托管的 SSH 隧道，请保持旧版运行。** 退出管理器会停止其管理的进程。新版无法接管已经运行的子进程。请在有独立访问路径的维护窗口切换。

1. 保留原应用。在控制台下载数据库备份，按需单独保存日志。备份和任务导出可能包含敏感的环境变量。
2. 仅构建请运行 `make package-darwin`。运行 `./build-macos.sh` 会在构建和验签后覆盖桌面的 `Rooster.app`，旧包保留在桌面的隐藏目录中，终端会打印回退路径。脚本不会退出或重启任何实例。
3. 确认可以断开隧道后，正常退出旧版并等待子进程退出。启动桌面上的新版应用（仅构建时启动 `target/Rooster.app`）。同一数据目录由 `rooster.lock` 互斥保护，锁被占用时新版拒绝启动。不要删除锁文件。
4. 新版直接使用原目录的 `rooster.db` 和 `logs/`，保留任务启用状态和执行历史。启用的常驻任务会自动启动。检查任务进程、隧道连通性与日志。若需回退，先退出新版，再启动保留的旧应用。

离线验证可使用下列命令。恢复目标目录必须不存在，恢复后所有任务都已禁用，历史日志路径会重新定位。不要直接启动未禁用任务的数据库副本。

```sh
cargo run --release --locked -- restore /path/to/backup.db /path/to/new-directory
ROOSTER_DATA_DIR=/path/to/new-directory ROOSTER_LISTEN=127.0.0.1:0 target/release/rooster
```

## 构建与运行

需要稳定版 Rust（1.89+）、系统 SQLite（3.38+）、Unix 环境。仓库内包含预构建控制台，修改前端需要 Node.js 24 和 pnpm 10。macOS 打包需要 Xcode Command Line Tools。

```sh
cargo build --release --locked
# 使用隔离目录试运行，实际端口见终端
ROOSTER_DATA_DIR="$(mktemp -d)" ROOSTER_LISTEN=127.0.0.1:0 target/release/rooster
```

```sh
cd web && pnpm install --frozen-lockfile && cd ..
make test
make package-darwin
```

桌面应用默认本地临时签名，可通过 `ROOSTER_SIGN_IDENTITY` 指定签名身份。点击菜单栏的橙色心电图标可打开控制台、查看实际监听地址或发送测试通知。应用运行期间，如果菜单栏空间不足，可在 Finder 中再次双击同一个应用打开控制台。任务失败通知可能显示任务名称。

## 测试

- `cargo test --locked` 运行单元测试和服务集成测试。默认功能使用独立临时目录、随机回环端口及仓库中的前端资源和 Go 数据样本，无需安装 Go 或 Node.js。
- `make test` 重建前端和 Release 服务，运行格式、编译、Clippy、Release 测试和前端 lint。
- `make test-browser` 使用本机 Chrome 验证 Agent 文档复制、任务创建、执行和日志展示。已执行 `make test` 时可直接运行 `cd web && pnpm test`。
- `cargo bench --locked --bench resources` 在 macOS 测量 Release 服务。HTTP 迁移的对比数据及复现方法见 [Axum 评估](docs/http-migration.md)。可选的 Go 实机往返测试和各测量场景见[迁移验收记录](docs/migration-audit.md#复现测试和测量)。

## 运行环境

| 变量 | 默认行为 |
| --- | --- |
| ROOSTER_DATA_DIR | macOS 使用 `~/Library/Application Support/Rooster`，Linux 使用 `$XDG_CONFIG_HOME/Rooster` 或 `~/.config/Rooster` |
| ROOSTER_LISTEN | `127.0.0.1:9090`，端口被占用时尝试后续 100 个端口，端口 0 由系统分配 |
| ROOSTER_MAX_CONCURRENT | 全局并发上限，0 表示不限 |
| ROOSTER_MAX_PER_TASK | 单任务并发上限，0 表示不限 |
| ROOSTER_EXECUTION_TIMEOUT | 所有任务的执行时限，例如 `30m`，默认不限。请留意对常驻隧道的影响 |

启动时由 `$SHELL -lic` 读取登录环境，最多尝试三次，每次限时 15 秒。环境加载失败时停止启动。补充 Homebrew 和系统路径后应用任务级变量。Shell 模式使用指定 Shell 或用户 Shell 的 `-lc` 参数，exec 模式直接传递参数列表。工作目录留空时继承管理器的目录。

常驻任务支持失败重试和退避。定时任务支持五段 cron、数字星期（0 为周日）、英文星期、时区前缀以及常用简写。停止时向进程组发送 TERM，两秒后强制停止。主动脱离进程组的程序不受管理。

日志按执行记录存放，每 20 MiB 轮转，最多保留三份 gzip 归档，轮转时清理超过 14 天的归档。历史记录清理需在控制台预览并确认。删除任务时同时清除其历史和受管日志。

仅监听 IPv4 回环地址。API 无身份认证，本机用户可调用接口执行命令，勿向外网暴露。参阅 [API 文档](docs/agent/references/api.md) 和 [架构说明](docs/architecture.md)。

## 异常退出与验收

正常退出会停止受管进程组。命令组长退出时，同组遗留进程也会被清理。管理器被强杀时，子进程仍可能存活。重启后，若上次监督执行的进程组仍存在，控制台显示「停止中」并暂停该任务的新启动。管理器不会向数据库记录的旧 PID 发送终止信号。旧组消失后，仍启用的常驻任务恢复监督。手动、定时执行和主动脱离进程组的程序需要单独核实。请先核对命令、进程归属和连接状态，避免重复启动。

[迁移验收报告](docs/migration-audit.md) 记录了测试环境、复现命令、限制及切换建议。
