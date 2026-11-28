//! 代理解析:给定目标主机,依据**显式传入的** `ProxyConfig` 决定
//! 直连还是走代理、走哪个代理。本模块不读任何环境变量。
//!
//! 进程启动时(任何线程创建之前)可以调用一次
//! [`ProxyConfig::from_env_bootstrap`] 把旧的环境变量配置读进来作为
//! 初始快照;此后环境变量与运行状态彻底脱钩。

use crate::config::ProxyConfig;

/// 解析结果:要么直连,要么经某个代理。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    Direct,
    ViaProxy(String),
}

/// 依据显式配置决定路由。`scheme` 为 "http" 或 "https"。
pub fn route_for(cfg: &ProxyConfig, scheme: &str, host: &str) -> Route {
    if bypasses_proxy(cfg, host) {
        return Route::Direct;
    }
    let proxy = match scheme {
        "https" => cfg.https.as_ref().or(cfg.http.as_ref()),
        _ => cfg.http.as_ref(),
    };
    match proxy {
        Some(p) => Route::ViaProxy(p.clone()),
        None => Route::Direct,
    }
}

/// no_proxy 匹配:精确匹配或后缀匹配(条目以 '.' 开头时匹配子域)。
fn bypasses_proxy(cfg: &ProxyConfig, host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    cfg.no_proxy.iter().any(|entry| {
        let e = entry.trim().to_ascii_lowercase();
        if e.is_empty() {
            return false;
        }
        if let Some(suffix) = e.strip_prefix('.') {
            host == suffix || host.ends_with(&e)
        } else {
            host == e
        }
    })
}

impl ProxyConfig {
    /// 仅在 `main()` 最开头、尚未创建任何线程时调用。
    ///
    /// 这是全进程唯一允许读代理类环境变量的地方;读到的值进入初始
    /// `AppConfig`,之后所有组件只从 `ConfigStore` 取配置。
    pub fn from_env_bootstrap() -> Self {
        fn get(keys: &[&str]) -> Option<String> {
            keys.iter()
                .find_map(|k| std::env::var(k).ok())
                .filter(|v| !v.is_empty())
        }
        let no_proxy = get(&["NO_PROXY", "no_proxy"])
            .map(|s| s.split(',').map(|x| x.trim().to_string()).collect())
            .unwrap_or_default();
        Self {
            http: get(&["HTTP_PROXY", "http_proxy"]),
            https: get(&["HTTPS_PROXY", "https_proxy"]),
            no_proxy,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> ProxyConfig {
        ProxyConfig {
            http: Some("http://proxy:8080".into()),
            https: Some("http://secure-proxy:8443".into()),
            no_proxy: vec!["localhost".into(), ".internal.example".into()],
        }
    }

    #[test]
    fn routes_via_explicit_config() {
        let c = cfg();
        assert_eq!(
            route_for(&c, "http", "radar-upstream.example"),
            Route::ViaProxy("http://proxy:8080".into())
        );
        assert_eq!(
            route_for(&c, "https", "radar-upstream.example"),
            Route::ViaProxy("http://secure-proxy:8443".into())
        );
    }

    #[test]
    fn no_proxy_bypasses() {
        let c = cfg();
        assert_eq!(route_for(&c, "http", "localhost"), Route::Direct);
        assert_eq!(route_for(&c, "http", "met1.internal.example"), Route::Direct);
        assert_eq!(route_for(&c, "http", "internal.example"), Route::Direct);
        // 不是后缀,不能误伤
        assert!(matches!(
            route_for(&c, "http", "notinternal.example"),
            Route::ViaProxy(_)
        ));
    }

    #[test]
    fn direct_when_no_proxy_configured() {
        assert_eq!(
            route_for(&ProxyConfig::direct(), "http", "any.example"),
            Route::Direct
        );
    }
}
