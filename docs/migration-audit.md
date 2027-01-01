# Rooster 迁移验收记录

审计基线为 `96c86ae62c530da51cd6cd0f7b37b3d6fb7e89be`。该提交包含三个 Go 入口、Fyne、完整 internal 源码、前端和测试。其直接后继 `9069c7fa206be94236d7c0a9a548e598547653c8` 删除 Go 工程并引入 Rust。本记录中的“修复后”数据采自迁移审计结束时的构建。后续菜单栏图标、桌面安装及提交前的状态写入修复未重新测量性能。

**结论为有条件试用，保留 Go 回退包。** macOS 和 Linux ARM64 的核心服务均通过隔离实测。纯服务空库 RSS 8 MiB，1000 条启用的调度配置约 10.42 MiB，菜单栏版约 73.89 MiB。无法据此承诺任意规模、强杀、跨平台或数月运行均安全。没有读取生产数据库、切换隧道或执行桌面安装。

## 逐项对照

表中代号沿用审计时的检查分类，原脚本可在 `e092886` 查看。S 为冒烟检查，R 为可靠性检查，现由 [Cargo 集成测试](../tests/service/) 执行。D 为 Go 差分，现有[接口契约及实机往返](../tests/service/api.rs)和[历史数据库测试](../tests/service/storage.rs)。B 为[浏览器测试](../web/tests/browser.test.ts)，P 为[资源测量](../benches/resources/)。历史测量值保留原始口径。

| Go 基准 | Rust 对应 | 验证与结论 |
|---|---|---|
| cmd/roosterd、roosterapp.Start | main、Engine::open | S/D/R。随机端口、占用回退、不同语言双向互斥、重启释放。旧版允许自定义绑定，新版只允许 127.0.0.1 |
| runner/environment、limits | environment、limits | S。登录 Shell 注入、PATH、覆盖变量、含空格中文目录、exec 参数和 shell 均可用。读取结果上限 4 MiB。三次失败、用户真实 profile、所有 Go 时长格式未穷举 |
| domain/task、POST /api/tasks | Task::parse、save | D。默认 shell、skip、on_failure、3、10。未知字段、空主机链接、null 集合、70 KB 请求和星期范围差分通过 |
| GET /api/tasks、GET /api/export | ordered_tasks、view | D/R。创建顺序、导出、运行状态、失败反馈、预览。UUID 和时间戳等动态字段未逐字比较 |
| PUT、DELETE /api/tasks/{id} | editable、delete | S/D。停用后编辑、忽略视图字段、删除历史与日志。改类型映射 404。PUT 返回存储的创建时间，旧版可能回显请求值 |
| POST /api/tasks/{id}/enable、disable | enable、tick | R。8 次快速切换，重复 enable 不清零退避，定时停用不再触发 |
| POST、GET /api/tasks/{id}/executions | start、history | S/R/D。手动、监督、定时、并发、启动失败及历史。缺失命令返回 422，失败历史无虚构 PID 和启动时间 |
| POST /api/executions/{id}/stop | Run、stop、poll_exit | S/R。停止、超时、忽略 TERM、自然失败后同组后台进程清理。Rust 宽限 2 秒，Go 为 3 秒 |
| engine.startSupervisor | finished、delay | S/R。两次失败停用、退避中重复启用、never、短命令及停用重启。指数延迟上限 16 秒按源码核对，未跑完所有重试组合 |
| reloadSchedules、nextRunTimes | schedule、tick | R 和 Rust 单测。实际每秒触发、停止，数字与英文星期、时区、月日与星期并集、纽约春季跳时。未实测系统休眠、回拨及秋季重复时刻 |
| GET /api/executions/{id}/logs、logfiles | logs、main | S/D/P 和单测。当前日志、下载、旧 .log、gzip、20 MiB 轮转、3 份归档、64 KiB 有序尾部、32 MiB 解压限制 |
| POST /api/maintenance/retention | retain、cleanup | S。预览、执行、保留最近一条。日志和 SQL 删除不具备跨介质原子性 |
| GET /api/backup、cmd/rooster-restore | main、store::restore | S/D/R。在线快照、独立恢复、禁用、不覆盖、路径重写、拒绝非空 WAL、异常 ID 和未来版本。恢复入口改为 rooster restore |
| sqlite.migrate、MarkInterruptedExecutions | schema.sql、store、Engine::open | R/D。v1 空表加 link、v2 真实 Go 数据往返、完整性及外键检查、SIGKILL 后二次重启、损坏文件拒绝、写失败模拟 |
| GET /api/health、skill、docs | handle、include_bytes! | S/B。实际读取 Markdown，浏览器复制 Skill 全文用模拟剪贴板。外部 Agent 未接入 |
| React、embed | web、webdist、build.rs | R/B。重建、逐文件比对、Chrome 创建、执行、查看日志，检查页面异常和 HTTP 错误。未逐一交互验证主题、筛选和所有对话框 |
| cmd/rooster Fyne | desktop.rs、Desktop.m | P。打包、验签、实际启动、健康检查和信号退出。没有按菜单发送通知或改系统设置。旧托盘地址展示、默认开浏览器和 ROOSTER_NO_BROWSER 未等价迁移 |
| Makefile、build-macos.sh、Actions | Makefile、macos、.github | 实跑 make test、package-darwin、sandbox.sh。审计时旧 install-desktop 已移除。后续已恢复 build-macos.sh 覆盖桌面应用的行为，make package-darwin 仍仅打包。无自动卸载或版本更新验证。远端 CI 未触发 |
| process_windows、lock_windows、跨平台 Fyne | Unix 进程组、AppKit | Linux ARM64 无桌面服务通过容器测试。Windows 缺失，Linux 无托盘，Intel Mac 未验证 |

### 设计变更的证据边界

未找到独立的产品审批记录，不能把实现差异标为已批准。迁移提交和 README 明确记录了原生 macOS 菜单栏、通知、独立测试包、只打包不安装、IPv4 回环限制和 Unix 前提。其他差异如自动打开控制台、停止宽限、PUT 时间戳、严格的重启策略校验、HTTP HEAD 和错误文本、部分 Cron 与时长表达式仍需产品确认。旧版可存入未知 restartPolicy，而新版会拒绝整库加载这类记录。切换前应在离线副本验证。

## 缺陷与修复复核

| 严重度 | 修复前证据 | 处置和验证 |
|---|---|---|
| 高 | 启动命令后才写第一条记录，数据库拒写时可能已产生外部副作用 | 先落 starting，再启动并记录 PID。R 用 SQLite 触发器拒绝插入，检查未创建标记文件。另在 macOS 复现写 running 失败后记录滞留 starting，修复后验证子进程已回收且历史为 failed。完成记录失败保留重试 |
| 高 | 组长自然退出时后台后代可能存活，停止后先回收再发信号存在 PID 复用窗口 | waitid + WNOWAIT 保留组长身份，清理进程组后 wait。R 验证 exit 3 的后台后代、强制终止与快速替换 |
| 高 | 强杀后实测 sleep 存活，原重启逻辑会再次启动监督任务 | 持久保留待确认的监督记录，仅用信号 0 检查进程组。R 证明跨两次重启无重复启动，组消失后恢复。无法接管遗留进程 |
| 高 | 恢复接受版本 99，直接写入可启动的库；旧 WAL、异常执行 ID 缺保护 | 验证副本和版本、目标锁、事务禁用和重写，再用硬链接无覆盖发布。D/R/S 验证。目标文件系统需支持硬链接 |
| 高 | 完成状态可能早于日志写完，写入线程错误只有 stderr，遗留管道可能长期占线程 | 跟踪写入线程、等待排空，超时取消管道读取，写入错误记入执行。S/P 验证 22 MB 和 90 MB 输出。阻塞的底层磁盘调用仍无法强制取消 |
| 中 | D 实测 Go 的 /var 路径被 Rust 的 /private/var 根拒绝，旧未压缩归档缺失 | 只对根做等价验证，保持受管 UUID 路径和文件校验，历史日志与归档均返回 200 |
| 中 | 手动启动失败 202、未知字段 201、空主机链接 201、合法大请求 422、失败信息缺失 | 恢复 1 MiB 请求限制、字段和历史处理，保留失败计数及原因。D 两端返回一致，R 覆盖失败状态 |
| 中 | 固定每秒 5 次唤醒、构建完整列表副本、预览先整份解压 | 信号和写请求唤醒，按时限等待，逐条序列化和环形尾缓冲。P 实测见下表 |
| 中 | 受限日期通配符组合计算错误，非法星期步长被接受 | 依据 robfig/cron 的 starBit 规则修复，固定日期单测验证 |
| 中 | 请求与调度共享锁，归档解压和快照阻塞调度 | 打开日志后释放锁，快照独立只读连接。两个 HTTP 工作者，S/R 验证快照与并发 |
| 低 | Chrome 实测 /vite.svg 404，中文控制台语言属性错误 | 删除过期引用，重建嵌入资源，R/B 复测 |

## 性能和资源口径

macOS 27.2.1 ARM64，Rust 1.101.0，Go 1.27.4，Node 24.13.1，pnpm 12.8.1。Rust 使用仓库 Release 配置，Go 按原 Makefile 的 go build 构建。统一临时 HOME、/bin/sh、空数据库和随机端口。使用 libproc 的 RSS 和 physical footprint，两者均以 KiB 记录。CPU 用进程自身用户和系统 Mach 时间差换算，100% 为一个核心，另以 ps 交叉核对。唤醒列为进程 interrupt wakeups 计数差，不能等同整机唤醒。每个阶段在末尾采样，未捕获瞬时峰值。启动从创建进程至首次 health 成功，未清空系统文件缓存。

| 场景 | Go | 修复前 Rust | 修复后 Rust |
|---|---:|---:|---:|
| 新进程启动 5 次中位数，ms | 20.25 | 48.06 | 41.67 |
| 后台二进制字节 | 17,546,498 | 3,506,672 | 3,593,792 |
| 空库 RSS / footprint | 20560 / 10016 | 8080 / 3392 | 8192 / 3440 |
| 空闲线程 / FD | 10 / 11 | 7 / 8 | 8 / 15 |
| 空闲 6 秒 CPU / 中断唤醒 | 0.000% / 2 | 0.012% / 30 | 0.000% / 0 |
| 10 条定时任务 RSS | 21648 | 8592 | 8624 |
| 100 条定时任务 RSS | 25648 | 9648 | 8848 |
| 1000 条定时任务 RSS | 33568 | 19136 | 10672 |
| 1000 条空闲 5 秒 CPU / 中断唤醒 | 0.000% / 1 | 0.270% / 25 | 0.000% / 0 |
| 150 次 true 合计秒 / 末次 RSS | 0.349 / 25936 | 0.556 / 9744 | 0.178 / 9456 |
| 90,000,000 字节输出秒 / 末次 RSS | 0.051 / 27248 | 0.197 / 9952 | 0.078 / 9664 |
| 连读 3 份归档后 4 秒 RSS | 28144 | 85744 | 9888 |
| 菜单栏整体 RSS / footprint | 119328 / 46929 | 75776 / 13632 | 75664 / 13424 |
| 菜单栏线程 / FD | 19 / 25 | 13 / 8 | 12 / 15 |

菜单栏和服务共用进程，无法直接拆分框架独占成本。Go 为关闭自动打开浏览器的 Fyne 可执行文件，Rust 为签名 AppKit 应用。Rust 桌面空闲 6 秒 CPU 0.021%，中断唤醒 4 次。纯服务达到空库 10 MiB 目标，未达到 5 MiB。桌面和千任务均超过目标。12 个直接依赖，链接系统 SQLite，Web 资源约 740 KiB。没有新增运行时依赖。

任务规模测试逐个创建启用的年度 Cron，列出后静置 5 秒。另一个实例运行三批各 50 个短命令、90 MB 日志和归档预览，再补足 1000 条配置。最终版的压力测试期间另有隔离的 worker 采样，耗时只作单机参考。每秒 0.000% 为采样精度下的舍入值。0 次短窗口唤醒不代表永不唤醒，调度器最长每 30 秒复核一次。

另测 10 个真实并行 sleep。Go、原 Rust、新 Rust 管理器 RSS 分别为 22912、9040、9152 KiB。三组子进程各自 RSS 合计均为 9760 KiB，未计入管理器。新版本 18 线程、55 FD，停止 4 秒后恢复到 8 线程、15 FD，RSS 8704 KiB。相对原 Rust，多一个 HTTP 工作者、唤醒 socket 和每条活动管道的取消描述符。代价是 FD 占用上升。未运行 100 或 1000 个同时活跃的系统进程，不应把配置数量解释为并发容量。

在混合压力后的 1000 条配置上又连续采样 120 秒，最终版 RSS 保持 11648 KiB，footprint 从 6320 降到 5568 KiB，线程与 FD 保持 8 和 15。12 个窗口共 4 次中断唤醒。该时段未观察到单调增长，只能说明这两分钟内的情况。修复前桌面样本 CPU 未按统一时基采集，因此原始表留空。

## 复查与复现

- 通过 cargo fmt --check、cargo check --locked、cargo clippy --locked --all-targets --all-features -- -D warnings、cargo test --locked（三项）、cargo build --release --locked。临时项目副本通过 pnpm install --frozen-lockfile、make test、make package-darwin 和 macos/sandbox.sh。另跑 pnpm typecheck。重建的 webdist 与交付内容一致。
- 独立 Linux ARM64 容器使用 rust:1-slim、系统 SQLite、lsof、Python 和 init，执行 cargo test、Release 构建、S 和 R。初次归档携带 macOS 资源文件导致静态检查失败，排除这些传输附加文件。损坏数据库样本移到单独目录避免活动 WAL 干扰，保留拒绝启动和内容不变断言，加入短文件及 4096 字节异常样本。最终均通过。
- 旧 Go 版本第一次完整测试的 TestRunnerStopsAndReapsProcessTree 观察到子进程尚在。随后 runner 包连续 5 次、全套 go test ./... 和 go test -race ./internal/... 通过。保留该波动，不假设 Go 每次都完全回收子进程。
- R 以 12 个客户端分别提交 24 个启动请求，skip 仅 1 个成功，parallel 在单任务限额下仅 2 个成功。验证端口冲突、跨站 Origin、Host、Sec-Fetch-Site 拒绝、私有数据库权限、非空 WAL、触发器模拟写拒绝、异常 ID、组长退出、TERM 忽略、自动停用与崩溃重启。测试包实测 19191 冲突拒绝、环境覆盖隔离、测试页标识和正常终止。
- 原始测量见 [migration-measurements.txt](migration-measurements.txt)。每行最后五项是本采样段的 package idle 唤醒、中断唤醒、上下文切换、CPU 百分比和秒数。目录里不保存数据库、日志内容或用户环境。

## 复现测试和测量

从仓库根目录运行。默认 Cargo 测试从 [Go 备份 SQL](../tests/fixtures/go-v2.sql) 重建旧库，并与同期创建接口的 JSON 比较。样本来自空目录启动的 `96c86ae`，仅将备份中临时路径替换为占位符，保留 JSON 的 SQLite BLOB 类型。实机往返另需 Go 和该提交的 Git 历史。浏览器检查需要本机 Chrome 及已安装的前端开发依赖。

```sh
make test
cd web && pnpm test && cd ..
# 可选，检查两个版本的锁、API 契约和 Go → Rust → Go 回退
work=$(mktemp -d)
git archive 96c86ae | tar -x -C "$work"
(cd "$work" && go build -o roosterd ./cmd/roosterd)
ROOSTER_GO_BINARY="$work/roosterd" cargo test --locked --test service live_go_round_trip -- --ignored

# 以下使用 macOS libproc。SOAK 指 10 秒采样区间的数量。
START_ONLY=1 cargo bench --locked --bench resources
CLEAN_TASKS=1 cargo bench --locked --bench resources
WORKERS=1 cargo bench --locked --bench resources
SOAK=12 cargo bench --locked --bench resources
make package-darwin
TRAY=1 cargo bench --locked --bench resources
```

默认场景执行 3 批各 50 个短命令，写入 90 MB 日志并预览归档，再补足至 10、100、1000 个任务。CLEAN_TASKS 只创建年度调度任务。WORKERS 单列 10 个子进程的 RSS。TRAY 测量打包应用和内嵌服务合计。ready 从启动到首次健康响应，包含客户端开销。RSS 和 footprint 为阶段末 KiB，pkg、interrupt 和 ctx 为阶段增量，CPU 百分比按单核计算。

### Cargo 测试迁移后的独立复测

macOS 27.2.1 arm64，rustc 1.101.0，Release。以下是新测量工具的一轮短采样，和上文历史审计分开记录。无头服务可执行文件为 3,593,776 字节。

| 场景 | RSS KiB | footprint KiB | 线程 | 文件描述符 |
|---|---:|---:|---:|---:|
| 空库空闲 6 秒 | 8208 | 3488 | 8 | 15 |
| 纯调度 10 条 | 8640 | 3840 | 8 | 15 |
| 纯调度 100 条 | 8864 | 4048 | 8 | 15 |
| 纯调度 1000 条 | 10608 | 5568 | 8 | 15 |
| 短命令及日志负载后补足 1000 条 | 11648 | 6496 | 8 | 15 |
| 运行 10 个 sleep 时的服务 | 9104 | 4368 | 18 | 55 |
| 停止 10 个 sleep 后 | 8736 | 4000 | 8 | 15 |
| 菜单栏应用含服务，空库空闲 6 秒 | 78432 | 13088 | 12 | 15 |

10 个 sleep 的 RSS 合计 9744 KiB，未计入服务。空库无头服务采样期间 CPU 显示 0.000%，pkg 和 interrupt 均为 0。菜单栏应用分别为 0.027%、1 和 4。短时回收结果不能证明长期无泄漏。

## 剩余风险和切换条件

1. **本地权限边界。** 无认证。其他本地进程能查看环境、备份、日志并以管理器用户身份执行命令。已检查回环、浏览器同源和禁止缓存，增加禁止页面嵌入与 MIME 嗅探。不能据此视作多用户安全隔离。旧文件权限不会自动收紧，路径检查与打开之间仍有竞争窗口。不要做端口转发。
2. **强杀和进程身份。** 未持久化 PID 的启动窗口、手动和定时遗留进程、主动 setsid、复用组号和权限变化仍可能造成漏管或过度等待。无法保证主机崩溃后恰好执行一次。未做真实断电、受限账户和物理磁盘写满测试。
3. **资源压力。** 无异步运行时或跨 await 持锁。SQLite 单连接和全局锁仍串行处理启动、列表及维护；大量历史清理先收集 ID，再逐条扫描归档目录，可能很慢。tiny_http 连接线程和队列没有系统级容量保证，两个缓慢响应仍可能卡住接口。默认任务并发不限。每次运行有独立日志线程，日志轮转同步压缩可能让高输出子进程等待。任务列表和环境常驻，前端打开时每两秒刷新。仍有基于内部 JSON 不变式的 unwrap 和按错误文本映射 HTTP 状态的技术债。
4. **验证期限。** 未运行多日稳定性、真实重启/休眠、生产备份、实际 SSH 隧道、系统通知授权和点击、真实升级卸载、Developer ID 公证或远端 CI。macOS 包为本地临时签名。仅在可信单用户环境试用，保留 Go 应用和独立备份，先对禁用的恢复副本核验任务与历史。安排独立访问路径，在维护窗口正常退出旧版并确认子进程退出，再切换。若需回退，先退出 Rust 并确认进程组清理，再用保留的旧应用，必要时从独立备份恢复。
