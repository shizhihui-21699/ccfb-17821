//! 数据面:配置切换不中断雷达体扫数据的接收与转发。
//!
//! 原则:**配置以连接为粒度生效,连接切换 make-before-break**。
//!
//! - 接收循环每处理一帧前 `store.get()` 拿一个快照(一次原子加载),
//!   这一帧的解析、打时间戳、转发决策都用这同一份快照,帧内一致;
//! - 配置变更时,连接管理器**先**用新配置建好新上游连接(可能要走
//!   新代理,握手需要数百毫秒),**再**原子换出旧连接;
//! - 旧连接进入 draining:不再接收新帧,已入队的帧发完即关。
//!   任何时刻转发器都持有至少一条可用连接,接收端无需停等。

use std::sync::Arc;

use arc_swap::ArcSwap;

use crate::config::{AppConfig, ConfigStore};

/// 一条到上游的转发连接(示意)。真实实现里是 TCP/TLS 流或
/// helper 子进程的 stdin。
pub struct UpstreamConn {
    /// 建连时使用的配置版本,便于核对"这条连接吃的是哪份配置"。
    pub config_version: u64,
}

impl UpstreamConn {
    /// 用指定配置建立连接。阻塞;可能走代理,握手耗时不可忽略——
    /// 所以它在后台线程里跑,绝不在接收循环里调用。
    pub fn connect(cfg: &AppConfig) -> std::io::Result<Self> {
        let route = crate::resolver::route_for(&cfg.proxy, "https", "upstream.example");
        // …实际建连,使用 route 与 cfg 的其余字段…
        let _ = route;
        Ok(Self { config_version: cfg.version })
    }

    /// 同步写一帧。真实实现里帧进发送队列、由写线程冲刷;
    /// 对"排空"语义没有影响(见 `drain`)。
    pub fn send_frame(&self, frame: &[u8]) -> std::io::Result<()> {
        // …写入上游…
        let _ = frame;
        Ok(())
    }
}

/// 等待旧连接排空:当不再有任何发送方持有它的 `Arc` 时,
/// 说明在途的帧都已写完,可以安全关闭。配合 `Forwarder::swap`
/// 的语义——swap 之后新帧都拿新连接,旧连接的引用计数只减不增。
pub fn drain(old: Arc<UpstreamConn>) {
    while Arc::strong_count(&old) > 1 {
        std::thread::yield_now();
    }
    // 此处 old 是最后一份引用,drop 即关闭连接。
}

/// 转发器:持有"当前可写"的连接。`send` 路径只做一次原子加载。
pub struct Forwarder {
    active: ArcSwap<UpstreamConn>,
}

impl Forwarder {
    pub fn new(initial: UpstreamConn) -> Self {
        Self { active: ArcSwap::from_pointee(initial) }
    }

    /// 接收/转发热路径调用。`load_full` 克隆 `Arc`,让这次发送
    /// 在连接上留下一份引用——`drain` 正是靠引用计数判断在途帧
    /// 是否走完;拿到的连接与其配置版本是配套的。
    pub fn send(&self, frame: &[u8]) -> std::io::Result<()> {
        self.active.load_full().send_frame(frame)
    }

    /// 换入已就绪的新连接,返回旧连接交由调用方排空。
    pub fn swap(&self, next: Arc<UpstreamConn>) -> Arc<UpstreamConn> {
        self.active.swap(next)
    }
}

/// 连接管理器主循环(独立线程):跟随配置版本,make-before-break。
///
/// ```ignore
/// let store = store.clone();
/// let fwd = forwarder.clone();
/// std::thread::spawn(move || connection_manager(&store, &fwd));
/// ```
pub fn connection_manager(store: &ConfigStore, forwarder: &Forwarder) {
    let mut applied = store.get().version;
    loop {
        let cfg = store.wait_newer_than(applied);
        // 1. 先用新配置把新连接建好;失败则退避重试,旧连接照常服务。
        let new_conn = match UpstreamConn::connect(&cfg) {
            Ok(c) => Arc::new(c),
            Err(_e) => {
                // log + backoff;这里简化为继续等下一次变更
                applied = cfg.version;
                continue;
            }
        };
        // 2. 原子切换;此后新帧走新连接。
        let old = forwarder.swap(new_conn);
        // 3. 旧连接排空后关闭:等所有在途发送方释放引用。
        //    体扫数据帧小、在途窗口短,通常在微秒级排空;
        //    真实实现里应再加一个超时强关兜底。
        drain(old);
        applied = cfg.version;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ProxyConfig;
    use chrono_tz::Tz;

    fn cfg(v_tz: Tz) -> AppConfig {
        AppConfig { version: 0, proxy: ProxyConfig::direct(), timezone: v_tz }
    }

    #[test]
    fn hot_swap_keeps_frames_flowing() {
        let store = Arc::new(ConfigStore::new(cfg(Tz::UTC)));
        let conn0 = UpstreamConn::connect(&store.get()).unwrap();
        let fwd = Arc::new(Forwarder::new(conn0));

        // 发送线程:模拟体扫数据连续到达
        let fwd_send = fwd.clone();
        let sender = std::thread::spawn(move || {
            for i in 0..10_000u32 {
                fwd_send.send(&i.to_le_bytes()).unwrap();
            }
        });

        // 控制线程:中途多次切换配置
        let store_ctl = store.clone();
        let fwd_ctl = fwd.clone();
        let ctl = std::thread::spawn(move || {
            for tz in [Tz::Asia__Shanghai, Tz::America__New_York, Tz::UTC] {
                let c = store_ctl.update(cfg(tz));
                let conn = UpstreamConn::connect(&c).unwrap();
                let old = fwd_ctl.swap(Arc::new(conn));
                drain(old);
            }
        });

        sender.join().unwrap();
        ctl.join().unwrap();
        // 不挂、不丢帧(发送线程从未因切换而失败)即通过
    }
}
