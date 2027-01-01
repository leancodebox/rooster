# Rooster

Rooster 是本地常驻进程和定时任务管理器。你可以在浏览器中创建任务、查看运行状态和日志、停止进程组，或通过 [HTTP API](docs/agent/references/api.md) 自动化这些操作。任务配置和执行历史保存在 SQLite 中，React 控制台随 Rust 可执行文件一起分发。macOS 另提供菜单栏应用和系统通知。

## 快速开始

需要 Unix 环境、Rust 1.89+ 和系统 SQLite 3.38+。仓库已包含预构建的控制台，直接构建服务无需安装 Node.js。

以下命令使用独立的空数据目录和随机回环端口，不会启动原数据目录中已启用的任务。

```sh
cargo build --release --locked
data_dir="$(mktemp -d)" &&
echo "$data_dir" &&
ROOSTER_DATA_DIR="$data_dir" ROOSTER_LISTEN=127.0.0.1:0 target/release/rooster
```

打开终端中 `rooster ready` 后的地址即可使用控制台。按 Ctrl+C 退出并停止受管进程。再次使用同一个数据目录可保留任务、执行历史和日志。默认数据目录和端口见[运行环境](#运行环境)。

**仅限本机使用。** 服务只监听 IPv4 回环地址。API 无身份认证，本机用户可通过接口以服务进程的身份执行命令。请勿将端口暴露到外网。

## macOS 菜单栏应用

打包需要 Xcode Command Line Tools、Node.js 24 和 pnpm 10。以下命令重建前端并生成 `target/Rooster.app`，不会替换已安装的应用。首次试用可先使用[独立测试空间](#独立测试空间)。已有实例请先阅读[切换说明](#从旧版切换)。

```sh
(cd web && pnpm install --frozen-lockfile)
make package-darwin
```

桌面应用默认本地临时签名，可通过 `ROOSTER_SIGN_IDENTITY` 指定签名身份。点击菜单栏的橙色心电图标可打开控制台、查看实际监听地址或发送测试通知。应用运行期间，如果菜单栏空间不足，可在 Finder 中再次双击同一个应用打开控制台。任务失败通知可能显示任务名称。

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

## 退出与恢复

正常退出会停止受管进程组。命令组长退出时，同组遗留进程也会被清理。管理器被强杀时，子进程仍可能存活。重启后，若上次监督执行的进程组仍存在，控制台显示「停止中」并暂停该任务的新启动。管理器不会向数据库记录的旧 PID 发送终止信号。旧组消失后，仍启用的常驻任务恢复监督。手动、定时执行和主动脱离进程组的程序需要单独核实。请先核对命令、进程归属和连接状态，避免重复启动。

[Go 到 Rust 迁移验收报告](docs/migration-audit.md) 记录了测试环境、复现命令、限制及切换建议。

## 服务架构与资源占用

Axum 在 Tokio 单线程运行时上处理 HTTP/1 请求。调度器通过定时器、写请求通知和子进程退出信号唤醒。SQLite、进程管理和日志解压保留同步实现，使用最多 3 个线程的阻塞池。这个上限不限制任务并发数，任务并发由 `ROOSTER_MAX_CONCURRENT` 和 `ROOSTER_MAX_PER_TASK` 控制。详见[架构说明](docs/architecture.md)。

在 macOS ARM64 上，迁移前的 tiny_http 服务空闲时有 8 个线程，迁移后的纯服务复测为 2 个线程，空库 RSS 约 8.1 MiB。8 并发测试中服务端 CPU 占用下降，空任务列表吞吐也有所下降。二进制体积增大，全量编译变慢。完整数据、测试口径及限制见 [Axum 迁移评估](docs/http-migration.md)。

## 测试与基准

- `cargo test --locked` 运行单元测试和服务集成测试。默认功能使用独立临时目录、随机回环端口及仓库中的前端资源和 Go 数据样本，无需安装 Go 或 Node.js。
- 前端相关测试需先运行 `(cd web && pnpm install --frozen-lockfile)`。`make test` 重建前端和 Release 服务，运行格式、编译、Clippy、Release 测试和前端 lint。
- `make test-browser` 使用本机 Chrome 验证 Agent 文档复制、任务创建、执行和日志展示。已执行 `make test` 时可直接运行 `cd web && pnpm test`。

在 macOS 上测量 Release 版服务，基准使用临时空库和随机回环端口。

```sh
# 启动、空闲资源、短进程、日志轮转及最多 1,000 条任务
cargo bench --locked --bench resources

# 空闲 36 秒后，分别以 1 和 8 个客户端测试健康检查与空任务列表
IDLE_SECONDS=36 HTTP_BENCH=1 cargo bench --locked --bench resources
```

其他测量场景及可选的 Go 实机往返测试见[迁移验收记录](docs/migration-audit.md#复现测试和测量)。
