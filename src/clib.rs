//! 只认环境变量的 C 库的处置策略。
//!
//! 按优先级:
//!
//! 1. **显式选项**(首选):大多数 C 库的环境变量只是"缺省值",
//!    都有 API 覆盖。例如 libcurl 读 `http_proxy`,但
//!    `CURLOPT_PROXY` 优先于环境变量——每个 easy handle 用配置
//!    快照显式设置,环境变量就被架空了:
//!
//!    ```ignore
//!    // 伪代码,绑定以实际使用的 curl crate 为准
//!    if let Route::ViaProxy(p) = route_for(&cfg.proxy, "https", host) {
//!        easy.proxy(&p)?;            // CURLOPT_PROXY,per-handle
//!    }
//!    easy.noproxy(&cfg.proxy.no_proxy.join(","))?; // CURLOPT_NOPROXY
//!    ```
//!
//!    时区同理:不要调 libc `localtime`,用 [`crate::timefmt`]
//!    的显式时区转换,libc 的 `TZ` 缓存就无人触碰。
//!
//! 2. **启动时一次性写死**(兜底):某个 C 库只有全局状态、没有
//!    per-handle 选项时,在 `main()` 最开头、**任何线程创建之前**
//!    把初始值写进环境(此刻单线程,写环境是安全的),运行期不再改。
//!    运行期切换通过"新连接用新显式选项"实现,该库只能吃到初始值
//!    的,接受这个限制并写进运维文档。
//!
//! 3. **helper 子进程**(最后手段):库既要读环境变量、又要跟随
//!    运行期切换时,把它隔离进一个短命 helper 进程,用
//!    [`crate::childenv::command_with_config`] 按当前快照 spawn。
//!    环境在 exec 时固化,父进程全程不写环境。雷达数据面只多一跳
//!    本机 IPC,切换时新 helper 起来、旧 helper 排空后退出
//!    (见 [`crate::dataplane`] 的 make-before-break)。

/// 在 `main()` 最开头调用:单线程阶段把启动配置写进环境,
/// 供"只有全局状态"的 C 库读取。此函数之后,全进程禁止再写环境。
///
/// 返回 `false` 表示调用时程序可能已经不是单线程(有其它线程在跑),
/// 调用方应当中止启动而不是侥幸继续。
///
/// # Safety contract(由调用方保证)
/// 必须在创建任何额外线程之前调用。
pub fn freeze_bootstrap_env(cfg: &crate::config::AppConfig) -> bool {
    // 无法可移植地枚举线程数;在 Linux 上可检查 /proc/self/task,
    // macOS 上检查 /proc 不存在,这里用任务目录计数做个尽力检查。
    #[cfg(target_os = "linux")]
    {
        let threads = std::fs::read_dir("/proc/self/task")
            .map(|d| d.count())
            .unwrap_or(usize::MAX);
        if threads > 1 {
            return false;
        }
    }
    // SAFETY-CONTRACT: 调用方保证此刻单线程。edition 2024 起
    // set_var 是 unsafe,这里靠本函数的调用约定满足其安全前提。
    unsafe {
        if let Some(p) = &cfg.proxy.http {
            std::env::set_var("HTTP_PROXY", p);
        }
        if let Some(p) = &cfg.proxy.https {
            std::env::set_var("HTTPS_PROXY", p);
        }
        if !cfg.proxy.no_proxy.is_empty() {
            std::env::set_var("NO_PROXY", cfg.proxy.no_proxy.join(","));
        }
        std::env::set_var("TZ", cfg.timezone.name());
    }
    true
}
