//! 子进程环境:子进程需要"继承修改后的值",但正确做法不是改父进程
//! 的环境变量表,而是在 spawn 时用配置快照**显式构造**子进程环境。
//!
//! `Command::env` 只在 exec 时生效,对父进程零影响,天然无线程竞争,
//! 也杜绝了"子进程读到半写入字符串"的模糊测试用例。

use std::process::Command;

use crate::config::AppConfig;

/// 基于当前进程环境,叠加配置快照中的代理与时区,构造子进程命令。
///
/// 语义:子进程看到的环境 = 父进程启动时的环境(冻结的)
///                    + 本次快照覆盖的 HTTP_PROXY/HTTPS_PROXY/NO_PROXY/TZ。
pub fn command_with_config(program: &str, cfg: &AppConfig) -> Command {
    let mut cmd = Command::new(program);
    apply_config_env(&mut cmd, cfg);
    cmd
}

/// 把快照里的代理/时区写进一个 `Command` 的环境。单独抽出便于测试。
pub fn apply_config_env(cmd: &mut Command, cfg: &AppConfig) {
    // 显式删除再按需设置:配置为 None 时,子进程不应看到父进程
    // 启动环境里残留的旧代理,否则"切直连"对子进程不生效。
    cmd.env_remove("HTTP_PROXY")
        .env_remove("http_proxy")
        .env_remove("HTTPS_PROXY")
        .env_remove("https_proxy")
        .env_remove("NO_PROXY")
        .env_remove("no_proxy");

    if let Some(p) = &cfg.proxy.http {
        cmd.env("HTTP_PROXY", p).env("http_proxy", p);
    }
    if let Some(p) = &cfg.proxy.https {
        cmd.env("HTTPS_PROXY", p).env("https_proxy", p);
    }
    if !cfg.proxy.no_proxy.is_empty() {
        let joined = cfg.proxy.no_proxy.join(",");
        cmd.env("NO_PROXY", &joined).env("no_proxy", &joined);
    }
    // 时区同样显式下发;chrono_tz 的名字与 IANA 名一致,libc 认。
    cmd.env("TZ", cfg.timezone.name());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ProxyConfig;
    use chrono_tz::Tz;

    fn snapshot() -> AppConfig {
        AppConfig {
            version: 7,
            proxy: ProxyConfig {
                http: Some("http://proxy-a:8080".into()),
                https: None,
                no_proxy: vec![".internal.example".into()],
            },
            timezone: Tz::Asia__Shanghai,
        }
    }

    #[test]
    fn child_sees_snapshot_env() {
        let cfg = snapshot();
        let out = command_with_config("/usr/bin/env", &cfg)
            .output()
            .expect("spawn env");
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert!(stdout.contains("HTTP_PROXY=http://proxy-a:8080\n"));
        assert!(stdout.contains("NO_PROXY=.internal.example\n"));
        assert!(stdout.contains("TZ=Asia/Shanghai\n"));
        // https 未配置 => 子进程不应看到 HTTPS_PROXY
        assert!(!stdout.lines().any(|l| l.starts_with("HTTPS_PROXY=")));
    }

    #[test]
    fn parent_env_untouched() {
        let cfg = snapshot();
        let before: Vec<_> = std::env::vars().collect();
        let _ = command_with_config("/usr/bin/true", &cfg).status();
        let after: Vec<_> = std::env::vars().collect();
        assert_eq!(before, after, "spawn 不得改变父进程环境");
    }
}
