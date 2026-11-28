//! 雷达数据汇聚服务 —— 配置下发重构。
//!
//! 线上事故的根因:工作线程运行期间调用 `std::env::set_var` 改写
//! 代理与时区,与 libc 内部对环境变量表(`environ`)的并发读取构成
//! 数据竞争——libc 扩容时 realloc 该表,读者拿到悬垂指针(段错误),
//! 或读到半写入的字符串(代理被换成攻击者主机)。
//!
//! 本 crate 的重构原则:
//!
//! 1. **环境变量写一次**:只在 `main()` 开头、任何线程创建之前
//!    (见 [`clib::freeze_bootstrap_env`]),运行期永不写环境。
//! 2. **配置走显式参数**:代理与时区封装在不可变的
//!    [`config::AppConfig`] 快照里,经 [`config::ConfigStore`]
//!    整体换发;解析与时间模块只从参数取值
//!    ([`resolver`], [`timefmt`])。
//! 3. **C 库分级处置**:显式选项 > 启动时冻结 > helper 子进程
//!    (见 [`clib`])。
//! 4. **子进程按快照构造环境**:spawn 时显式传入,父进程环境不变
//!    (见 [`childenv`])。
//! 5. **数据面不中断**:配置以连接为粒度生效,连接切换
//!    make-before-break(见 [`dataplane`])。

pub mod childenv;
pub mod clib;
pub mod config;
pub mod dataplane;
pub mod resolver;
pub mod timefmt;
