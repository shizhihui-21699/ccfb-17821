# 配置下发重构设计:运行期不再触碰进程环境变量

## 1. 事故根因

旧实现在收到"切换上游代理"指令后,于**工作线程运行期间**调用
`std::env::set_var` 改写 `HTTP_PROXY`/`TZ`。这同时踩了两个雷:

- **数据竞争(UAF)**:glibc 的 `setenv` 在环境变量表(`environ`)
  容量不足时会 `realloc` 整张表;其他线程里 `getenv`、`localtime`
  (读 `TZ`)、`getaddrinfo`(glibc 部分路径读 `RES_OPTIONS` 等)持有的
  是指向旧表的指针,表被释放后即为悬垂指针 → 偶发段错误。
- **撕裂读(torn read)**:读线程可能拿到写了一半的字符串。模糊测试
  构造出的"代理地址被换成攻击者主机"正是这一类的安全后果——配置
  通道一旦被撕裂读污染,就成了流量劫持入口。

Rust 从 edition 2024 起把 `std::env::set_var` 标记为 `unsafe`,
官方立场即"多线程程序中改环境变量本质不安全"。结论:**运行期写
环境变量这条路必须彻底堵死,而不是加锁修补**——锁管得住自己的
代码,管不住 libc 内部的读。

## 2. 不变式

1. **环境变量写一次**:只允许在 `main()` 开头、任何线程创建之前
   写环境(`clib::freeze_bootstrap_env`),之后全进程只读不写。
2. **配置走显式参数**:代理与时区封装在不可变的 `AppConfig`
   快照里,经 `ConfigStore`(`ArcSwap` + 版本号 + 变更通知)
   **整体换发**。读者拿到 `Arc<AppConfig>`,在一次操作内看到
   自洽的配置;不存在"半写入"状态,旧快照在读者释放前保持存活。
3. **子进程按快照构造环境**:spawn 时 `Command::env` 显式传入,
   父进程环境不变,子进程在 exec 时拿到固化副本——"子进程继承
   修改后的值"不需要改父进程的表。
4. **数据面不中断**:配置以连接为粒度生效,连接切换
   make-before-break。

## 3. 模块划分(src/)

| 模块 | 职责 |
|---|---|
| `config` | `AppConfig`/`ProxyConfig` 快照;`ConfigStore`:无锁读(`get`)、版本化换发(`update`)、变更等待(`wait_newer_than`) |
| `resolver` | `route_for(cfg, scheme, host)`:显式配置决定直连/走代理,no_proxy 后缀匹配;`from_env_bootstrap` 仅在启动时调用一次 |
| `timefmt` | 用 chrono-tz 自带时区库做本地时间转换,时区由参数传入;**不再调用 libc `localtime`** |
| `childenv` | `command_with_config`:按快照构造子进程环境(含"配置为 None 时显式删除残留变量") |
| `clib` | 只认环境变量的 C 库的三级处置策略(见下) |
| `dataplane` | `Forwarder` + `connection_manager`:make-before-break 换连接,旧连接引用计数排空后关闭 |

## 4. 只认环境变量的 C 库:三级处置

1. **显式选项(首选)**:环境变量在大多数 C 库里只是缺省值。
   libcurl 有 `CURLOPT_PROXY`/`CURLOPT_NOPROXY`(per-handle,
   优先于环境变量);时区转换改为 Rust 侧显式时区后,libc 的
   `TZ` 缓存无人触碰。每个新连接/新 handle 用当前快照配置,
   运行期切换自然生效。
2. **启动时冻结(兜底)**:库只有全局状态、无 per-handle 选项时,
   启动阶段把初始值写进环境(单线程,安全),运行期不再改;
   该库吃不到运行期切换的限制写进运维文档。
3. **helper 子进程(最后手段)**:库既要读环境又要跟随切换时,
   隔离进短命 helper 进程,用 `childenv` 按当前快照 spawn;
   切换 = 起新 helper、旧 helper 排空退出。数据面多一跳本机
   IPC,换来父进程环境全程冻结。

## 5. 数据面:make-before-break

- 接收循环每帧 `store.get()`(一次原子加载),该帧的解析、
  时间戳、转发决策用同一份快照,帧内一致。
- 配置变更 → 连接管理器**先**用新配置建好新上游连接(走新代理
  的握手可能数百毫秒,在后台线程做),**再**原子换入 `Forwarder`。
- 旧连接进入 draining:`send` 路径用 `load_full` 在连接上留一份
  `Arc` 引用,引用计数归零即在途帧走完,关闭旧连接。
- 任何时刻转发器持有至少一条可用连接,接收端不停等;新连接
  建不起来时旧连接照常服务,退避重试。

## 6. 验证

- `cargo test`:8 个测试全绿,包括
  - `hot_swap_keeps_frames_flowing`:发送线程连续发 1 万帧,
    控制线程中途 3 次切换配置换连接,不挂不丢帧;
  - `child_sees_snapshot_env` / `parent_env_untouched`:子进程
    看到快照值,父进程环境前后逐字节一致。
- 建议补充:在 CI 用 Miri(`cargo miri test`)跑并发用例,
  可把"环境变量并发读写"这类 UB 在测试期钉死;模糊测试的
  目标从"环境变量解析"改为"`AppConfig` 反序列化/校验",
  配置入口集中后攻击面也随之收敛。

## 7. 迁移清单(对旧代码)

1. 全局搜索 `set_var`/`remove_var`/`setenv`,除
   `freeze_bootstrap_env` 外全部删除。
2. 域名解析、时间格式化调用点改为从 `ConfigStore::get()`
   取快照传参。
3. C 库调用点按第 4 节分级改造。
4. 子进程 spawn 点统一走 `command_with_config`。
5. lint 防线:`#![deny(unsafe_code)]` 施加于除 `clib` 外的
   所有模块,运行期写环境在编译期即被拒绝。
