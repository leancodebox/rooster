# Rooster 运行结构

- `src/main.rs` 处理启动参数、回环 HTTP 服务、嵌入式控制台和退出信号。Axum 运行在 Tokio 单线程运行时上，两个请求许可限制同时缓冲的 API 请求体和同步业务处理。调度与 API 共用最多三个阻塞线程，文件下载也由该线程池分块读取。详见 [HTTP 迁移实测](http-migration.md)。
- `src/engine.rs` 管理任务、执行进程组、停止与重试。HTTP 操作与调度循环共享一个互斥锁，锁只在同步代码中使用。写请求用 Notify 唤醒调度器，Tokio 监听子进程退出。独立的异步任务收到 SIGINT 或 SIGTERM 后关闭 API 请求许可并唤醒调度器，避免 SQLite 写入等待延迟退出信号的处理。按最近的重试、执行时限、停止期限和 Cron 时间等待，最长 30 秒复核一次墙钟。
- `src/environment.rs` 加载登录环境，`src/limits.rs` 解析并发和超时设置，`src/schedule.rs` 计算下次触发时间。
- `src/schema.sql` 和 `src/store.rs` 维护 SQLite 结构、执行历史与离线恢复。启动时先获取目录锁，再打开数据库。恢复只写新目录。
- `src/logs.rs` 通过管道合并标准输出与错误输出，每个执行独立写入日志，完成前等待管道排空。归档预览用 64 KiB 环形缓冲区，解压上限 32 MiB。日志读取和清理按任务与执行 UUID 核对路径。
- `web/` 构建到 `webdist/`，`build.rs` 将其嵌入二进制。桌面构建还会链接 `macos/Desktop.m`，主线程处理菜单栏和通知，后台线程运行调度器。
