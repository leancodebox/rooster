# Rooster 运行结构

- `src/main.rs` 处理启动参数、回环 HTTP 服务、嵌入式控制台和退出信号。
- `src/engine.rs` 管理任务、执行进程组、停止与重试。HTTP 操作与调度循环共享一个互斥锁，命令变更、子进程退出和退出信号通过 Unix socket 唤醒调度器。按最近的重试、执行时限、停止期限和 Cron 时间等待，最长 30 秒复核一次墙钟。
- `src/environment.rs` 加载登录环境，`src/limits.rs` 解析并发和超时设置，`src/schedule.rs` 计算下次触发时间。
- `src/schema.sql` 和 `src/store.rs` 维护 SQLite 结构、执行历史与离线恢复。启动时先获取目录锁，再打开数据库。恢复只写新目录。
- `src/logs.rs` 通过管道合并标准输出与错误输出，每个执行独立写入日志，完成前等待管道排空。归档预览用 64 KiB 环形缓冲区，解压上限 32 MiB。日志读取和清理按任务与执行 UUID 核对路径。
- `web/` 构建到 `webdist/`，`build.rs` 将其嵌入二进制。桌面构建还会链接 `macos/Desktop.m`，主线程处理菜单栏和通知，后台线程运行调度器。
