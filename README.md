<div align="center">

<img src="web/public/rooster.png" alt="Rooster" width="96" />

# Rooster

**本地任务守护与调度，让常驻进程、定时命令和 Agent 操作集中在一处。**

![Rust](https://img.shields.io/badge/Rust-1.89%2B-D65A31?logo=rust&logoColor=white)
![Axum](https://img.shields.io/badge/Axum-0.8-343A46)
![React](https://img.shields.io/badge/React-19-149ECA?logo=react&logoColor=white)
![SQLite](https://img.shields.io/badge/Storage-SQLite-419652?logo=sqlite&logoColor=white)
![Agent API](https://img.shields.io/badge/Agent-HTTP_API-E05392)
[![License](https://img.shields.io/badge/License-MIT-F0B429)](LICENSE)

[功能一览](#功能一览) · [快速开始](#快速开始) · [macOS 菜单栏](#macos-菜单栏) · [Agent 接入](#agent-接入) · [运行配置](#运行配置) · [开发与测试](#开发与测试)

</div>

---

Rooster 把 Web 控制台、任务调度和日志查看打包进一个可执行文件。你可以用它守护开发服务、定时运行备份脚本，也可以让本地 Agent 通过 HTTP API 查看任务和执行结果。macOS 还提供菜单栏入口和系统通知。

## 功能一览

| | 常驻任务 `resident` | 定时任务 `scheduled` |
| --- | --- | --- |
| 适合管理 | 开发服务、SSH 隧道、后台进程 | 定期备份、同步、巡检脚本 |
| 启用后 | 启动进程并持续监督 | 按 Cron 计划触发 |
| 停用后 | 停止自动监督及其启动的进程 | 取消后续触发，当前执行继续 |
| 自动策略 | 重启策略、失败上限、指数退避 | 时区、跳过重叠或允许并行 |

两类任务都可以单独**运行一次**。你可以先手动验证命令，查看退出码和日志，再启用自动运行。

- **命令与环境**　使用 Shell 管道和重定向，或直接传入程序和参数。每个任务可指定工作目录和环境变量。
- **记录与日志**　查看执行历史、预览日志尾部、下载轮转归档。任务配置和执行记录保存在 SQLite 中。
- **备份与恢复**　支持导出任务配置、下载数据库快照，以及在新目录中离线恢复。

## 快速开始

准备 **Rust 1.89+**、**SQLite 3.38+** 和 Unix 环境。仓库已包含构建好的 React 控制台，运行服务无需 Node.js。

```sh
cargo build --release --locked &&
data_dir="$(mktemp -d)" &&
ROOSTER_DATA_DIR="$data_dir" ROOSTER_LISTEN=127.0.0.1:0 target/release/rooster
```

上面的命令使用临时空目录和随机端口。打开终端中 `rooster ready` 后的地址，创建第一个任务。

1. 选择定时任务，填写命令 `echo hello` 和计划 `0 * * * *`，先保持停用。
2. 点击「运行一次」，在执行日志中确认输出 `hello`。
3. 启用任务后，每小时整点执行。按 Ctrl+C 退出服务并停止受管进程。

日常使用可直接运行 `target/release/rooster`。默认地址为 [127.0.0.1:9090](http://127.0.0.1:9090)，实际端口以启动日志为准。默认目录中已启用的常驻任务会自动启动。

> [!WARNING]
> 服务仅监听 IPv4 回环地址，API 无身份认证。本机用户可读取任务配置并以服务进程的身份执行命令。请勿将端口暴露到外网。

## macOS 菜单栏

打包需要 Xcode Command Line Tools、Node.js 24 和 pnpm 10。以下命令重建前端并生成 `target/Rooster.app`，不会替换已安装的应用。首次试用可先使用下方的独立测试空间。已有实例请先阅读[切换说明](#切换与恢复)。

```sh
(cd web && pnpm install --frozen-lockfile)
make package-darwin
```

桌面应用默认本地临时签名，可通过 `ROOSTER_SIGN_IDENTITY` 指定签名身份。点击菜单栏的橙色心电图标可打开控制台、查看实际监听地址或发送测试通知。应用运行期间，如果菜单栏空间不足，可在 Finder 中再次双击同一个应用打开控制台。任务失败通知可能显示任务名称。

<details>
<summary><strong>独立测试空间</strong> · 在 19191 端口试用，不占用正式实例的数据目录</summary>

在 macOS 上执行 `./macos/sandbox.sh`，然后打开 `.local-test/Rooster Test.app`。菜单栏显示橙色 Rooster 图标和「测试」字样，控制台为 [测试空间](http://127.0.0.1:19191)。测试包使用独立应用标识，只读写应用旁边的 `data/` 作为任务数据目录，端口被占用时直接退出。不要将测试包移到其他目录。重建前先退出测试应用并移走旧测试包，保留数据目录。

测试空间隔离数据库、日志、锁和监听端口。命令仍以当前用户身份在本机执行，仍可访问本机文件和网络。请勿导入启用中的隧道或重复运行生产服务。

</details>

## Agent 接入

在控制台顶部打开 **Agent 接入**，复制当前服务地址、文档链接或全文。操作指南和 API 文档随程序分发，也可以直接通过本地服务读取。

| 入口 | 用途 |
| --- | --- |
| `GET /api/health` | 检查服务是否就绪 |
| `GET /api/skill` | 阅读 [Rooster Skill](docs/agent/SKILL.md)，了解任务操作流程 |
| `GET /api/docs` | 查阅 [HTTP API](docs/agent/references/api.md) 的字段、默认值、错误和示例 |
| `GET /api/tasks` | 查看任务、运行状态和下次触发时间 |

```sh
# 换成启动日志中的实际地址
export ROOSTER_BASE_URL=http://127.0.0.1:9090
curl --fail "$ROOSTER_BASE_URL/api/health"
curl --fail "$ROOSTER_BASE_URL/api/tasks"
```

## 运行配置

| 环境变量 | 用途 | 默认值 |
| --- | --- | --- |
| `ROOSTER_LISTEN` | 首选监听地址，端口 0 表示自动分配 | `127.0.0.1:9090` |
| `ROOSTER_DATA_DIR` | 数据库、锁和日志目录 | 见下方系统路径 |
| `ROOSTER_MAX_CONCURRENT` | 全局并发上限 | `0`，不限 |
| `ROOSTER_MAX_PER_TASK` | 单任务并发上限 | `0`，不限 |
| `ROOSTER_EXECUTION_TIMEOUT` | 所有任务的执行时限，例如 `30m`，也影响常驻隧道 | 不限 |

默认端口被占用时，服务会依次尝试后续 100 个端口。默认数据目录按系统选择。

- **macOS**　`~/Library/Application Support/Rooster`
- **Linux**　`$XDG_CONFIG_HOME/Rooster` 或 `~/.config/Rooster`

<details>
<summary><strong>执行环境、调度规则与日志保留</strong></summary>

启动时由 `$SHELL -lic` 读取登录环境，最多尝试三次，每次限时 15 秒。环境加载失败时停止启动。补充 Homebrew 和系统路径后应用任务级变量。Shell 模式使用指定 Shell 或用户 Shell 的 `-lc` 参数，exec 模式直接传递参数列表。工作目录留空时继承管理器的目录。

常驻任务支持失败重试和退避。定时任务支持五段 cron、数字星期（0 为周日）、英文星期、时区前缀以及常用简写。停止时向进程组发送 TERM，两秒后强制停止。主动脱离进程组的程序不受管理。

日志按执行记录存放，每 20 MiB 轮转，最多保留三份 gzip 归档，轮转时清理超过 14 天的归档。历史记录清理需在控制台预览并确认。删除任务时同时清除其历史和受管日志。

</details>

## 切换与恢复

**如果当前连接依赖 Rooster 托管的 SSH 隧道，请保持旧版运行。** 退出管理器会停止其管理的进程。新版无法接管已经运行的子进程。请在有独立访问路径的维护窗口切换。

<details>
<summary><strong>从旧版切换、备份与回退</strong></summary>

1. 保留原应用。在控制台下载数据库备份，按需单独保存日志。备份和任务导出可能包含敏感的环境变量。
2. 仅构建请运行 `make package-darwin`。运行 `./build-macos.sh` 会在构建和验签后覆盖桌面的 `Rooster.app`，旧包保留在桌面的隐藏目录中，终端会打印回退路径。脚本不会退出或重启任何实例。
3. 确认可以断开隧道后，正常退出旧版并等待子进程退出。启动桌面上的新版应用（仅构建时启动 `target/Rooster.app`）。同一数据目录由 `rooster.lock` 互斥保护，锁被占用时新版拒绝启动。不要删除锁文件。
4. 新版直接使用原目录的 `rooster.db` 和 `logs/`，保留任务启用状态和执行历史。启用的常驻任务会自动启动。检查任务进程、隧道连通性与日志。若需回退，先退出新版，再启动保留的旧应用。

离线验证可使用下列命令。恢复目标目录必须不存在，恢复后所有任务都已禁用，历史日志路径会重新定位。不要直接启动未禁用任务的数据库副本。

```sh
cargo run --release --locked -- restore /path/to/backup.db /path/to/new-directory
ROOSTER_DATA_DIR=/path/to/new-directory ROOSTER_LISTEN=127.0.0.1:0 target/release/rooster
```

</details>

<details>
<summary><strong>异常退出后如何恢复监督</strong></summary>

正常退出会停止受管进程组。命令组长退出时，同组遗留进程也会被清理。管理器被强杀时，子进程仍可能存活。重启后，若上次监督执行的进程组仍存在，控制台显示「停止中」并暂停该任务的新启动。管理器不会向数据库记录的旧 PID 发送终止信号。旧组消失后，仍启用的常驻任务恢复监督。手动、定时执行和主动脱离进程组的程序需要单独核实。请先核对命令、进程归属和连接状态，避免重复启动。

[Go 到 Rust 迁移验收报告](docs/migration-audit.md) 记录了测试环境、复现命令、限制及切换建议。

</details>

## 开发与测试

Axum 在 Tokio 单线程运行时上处理 HTTP/1 请求。SQLite、进程管理和日志解压保留同步实现，共用最多 3 个线程的阻塞池。任务并发数由[运行配置](#运行配置)单独控制。

| macOS ARM64 纯服务 | tiny_http | Axum + Tokio |
| --- | ---: | ---: |
| 空闲线程 | 8 | 2 |
| 空库 RSS | 8,272 KiB | 8,256 KiB |
| 可执行文件 | 3.43 MiB | 3.75 MiB |

新版数据来自退出信号修复后的单轮复测。迁移对比中，8 并发下服务端 CPU 占用降低，空任务列表吞吐下降，全量编译耗时增加。

[架构说明](docs/architecture.md) · [Axum 迁移实测](docs/http-migration.md) · [Go 到 Rust 迁移验收](docs/migration-audit.md)

<details>
<summary><strong>测试命令与资源基准</strong></summary>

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

</details>
