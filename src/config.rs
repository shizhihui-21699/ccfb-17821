//! 配置快照与下发。
//!
//! 不变式:工作线程启动后,任何代码不得调用 `std::env::set_var` /
//! `remove_var`(或 libc `setenv`)。运行时配置只通过 [`ConfigStore`]
//! 以不可变快照的形式流动:读者 `get()` 拿到一个 `Arc<AppConfig>`,
//! 在自己这次操作的生命周期内看到一致的值;写者整体换入新快照,
//! 旧快照在所有读者释放前保持存活——不存在"半写入"状态。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use arc_swap::ArcSwap;
use chrono_tz::Tz;

/// 代理配置。所有字段都是显式值,不从环境变量隐式回填。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyConfig {
    /// 例:"http://proxy1.example:8080"。`None` 表示直连。
    pub http: Option<String>,
    pub https: Option<String>,
    /// 绕过代理的主机后缀列表,如 ["localhost", ".internal.example"]。
    pub no_proxy: Vec<String>,
}

impl ProxyConfig {
    pub fn direct() -> Self {
        Self { http: None, https: None, no_proxy: Vec::new() }
    }
}

/// 一份完整、自洽的运行时配置。整体替换,不做原地修改。
#[derive(Debug, Clone)]
pub struct AppConfig {
    /// 单调递增的版本号,便于日志对账与调试。
    pub version: u64,
    pub proxy: ProxyConfig,
    /// 显式时区;时间转换模块只认这个值,不读 `TZ`。
    pub timezone: Tz,
}

/// 配置存取与变更通知。
///
/// - `get()` 是无锁读(一次原子加载),可以在接收/转发热路径上随手调用;
/// - `subscribe()` 给需要"被唤醒"的组件(如连接管理器)一个变更信号;
/// - `update()` 只在控制线程(收到切换指令处)调用。
pub struct ConfigStore {
    current: ArcSwap<AppConfig>,
    version: AtomicU64,
    // 简化版 watch:版本号 + Condvar。若项目已用 tokio,
    // 可直接换成 tokio::sync::watch<Arc<AppConfig>>。
    change: Mutex<()>,
    changed: Condvar,
}

impl ConfigStore {
    pub fn new(initial: AppConfig) -> Self {
        Self {
            current: ArcSwap::from_pointee(initial),
            version: AtomicU64::new(0),
            change: Mutex::new(()),
            changed: Condvar::new(),
        }
    }

    /// 取当前快照。热路径可用;返回的 `Arc` 保证这次操作期间配置不变。
    pub fn get(&self) -> Arc<AppConfig> {
        self.current.load_full()
    }

    /// 换入新配置。自动分配版本号并唤醒所有等待者。
    pub fn update(&self, mut next: AppConfig) -> Arc<AppConfig> {
        let v = self.version.fetch_add(1, Ordering::AcqRel) + 1;
        next.version = v;
        let next = Arc::new(next);
        self.current.store(next.clone());
        let _guard = self.change.lock().unwrap();
        self.changed.notify_all();
        next
    }

    /// 阻塞等待配置版本超过 `seen`,返回新快照。
    /// 连接管理器用它实现"配置变了再重建连接"。
    pub fn wait_newer_than(&self, seen: u64) -> Arc<AppConfig> {
        let mut guard = self.change.lock().unwrap();
        loop {
            let cur = self.get();
            if cur.version > seen {
                return cur;
            }
            let (g, _timeout) = self
                .changed
                .wait_timeout(guard, std::time::Duration::from_secs(60))
                .unwrap();
            guard = g;
        }
    }
}
