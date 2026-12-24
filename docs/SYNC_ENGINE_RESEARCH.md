# RunDrive — OneDrive 同步引擎选型调研

Status: historical research snapshot (2026-12-16); S0 was implemented later and is now in scope (see `docs/SYNC_PLAN.md` and `docs/PROGRESS.md`). The "current state" section below describes the repository before S0.
Last updated: 2026-12-16

本文回答两个问题：

1. 现成的同步引擎里，哪些可以**直接引用**，哪些只能**参考设计**？
2. 如果给 RunDrive 增加 OneDrive 同步能力，最小可行、风险可控的路线是什么？

结论先行：

- **没有一个可以直接链接进 Rust 的成熟 OneDrive 双向同步引擎。**
- 最接近“可照抄架构”的是 **KOneDrive**（Rust，GPL-3.0）和 **abraunegg/onedrive**
  （D，GPL-3.0），但两者都是 GPL，只能参考设计与行为，不能把代码搬进 MIT 的
  RunDrive。
- 许可证允许借鉴代码的是 **rclone**（Go，MIT）、**Mutagen**（Go，MIT 核心）、
  **maestral**（Python，MIT）和 **osync**（Shell，BSD-3-Clause）。
- OneDrive 的增量能力来自 **Microsoft Graph delta**，不是 rsync 协议；因此
  “同步算法”本身不是难点，难点是**本地状态机、冲突处理、崩溃恢复和 Graph 的边界情况**。
- 推荐自研一个**状态库 + 纯计划器 + 条件提交**的引擎，复用现有 Graph 客户端和传输队列；
  先做单向镜像，再做双向，最后加实时通知与文件监听。

---

## 1. RunDrive 现状（与同步相关的部分）

当前仓库是 Plan C：远程文件浏览器 + 按需上传/下载，明确**没有**同步引擎、delta
游标、SQLite 状态库或文件监听（见 `GOAL.md`、`AGENTS.md`、`docs/PLAN.md` §13）。

已经具备、可以直接复用的能力：

| 能力 | 位置 | 对同步的价值 |
|---|---|---|
| OAuth PKCE + refresh token 持久化 | `crates/infrastructure/src/auth/` | 同步引擎不需要再碰认证 |
| Graph 客户端（列表、下载、简单上传、上传会话） | `crates/infrastructure/src/graph/client.rs` | 补 delta / move / delete / update 即可 |
| `.partial` + 原子 rename | `crates/infrastructure/src/fs/partial.rs` | 下载提交的安全边界 |
| 上传会话 + 分块重试 | `application/src/transfer_queue.rs` | 大文件同步可直接复用 |
| 传输队列（并发、取消、Retry-After） | `application/src/transfer_queue.rs` | 同步任务可以复用同一套限流 |
| 端口/用例/组合根的依赖规则 | `crates/app/tests/architecture.rs` | 新引擎必须继续遵守 |

需要新增的边界：

- `domain`：同步条目、版本、步骤、冲突等纯模型。
- `application`：`SyncGateway` / `SyncStateStore` / `LocalScanner` / `FileWatcher` 端口，
  以及纯函数式的 `plan()` 和 `SyncEngine` 用例。
- `infrastructure`：SQLite 状态库、Graph delta/变更请求、`notify` 文件监听。
- `ui`：同步根目录设置、同步状态页、冲突列表。

**注意**：`AGENTS.md` 和 `GOAL.md` 目前把“full sync engine / delta cursor / SQLite state DB”
列为 non-goal。真正开工前必须先改这两份文档的产品范围，否则实现会与仓库规则冲突。

---

## 2. 候选项目总览

“可引用”一列的含义：

- **可直接依赖**：许可证兼容，且是 Rust 库/ crate。
- **可参考代码**：许可证兼容，但不是 Rust 或不是库。
- **仅参考设计**：copyleft 许可证，不能把代码并入 MIT 项目。
- **不适用**：解决的是别的问题。

| 项目 | 语言 | 许可证 | 活跃度（2026-12） | 角色 | 可引用 |
|---|---|---|---|---|---|
| [abraunegg/onedrive](https://github.com/abraunegg/onedrive) | D | GPL-3.0 | 13.1k★，日更 | 最成熟的 Linux OneDrive 双向客户端 | 仅参考设计 |
| [KOneDrive](https://github.com/kartas39/konedrive) | Rust | GPL-3.0-or-later | 22★，日更 | Rust 版 OneDrive 双向 + Files On-Demand | 仅参考设计 |
| [jstaf/onedriver](https://github.com/jstaf/onedriver) | Go | GPL-3.0 | 2.5k★ | FUSE 按需挂载，delta 轮询 | 仅参考设计 |
| [rclone](https://github.com/rclone/rclone) | Go | MIT | 61.7k★ | OneDrive backend + bisync | 可参考代码（非 Rust） |
| [Mutagen](https://github.com/mutagen-io/mutagen) | Go | MIT（核心） | 4.7k★ | 通用双向同步/开发同步 | 可参考代码（非 Rust） |
| [Syncthing](https://github.com/syncthing/syncthing) | Go | MPL-2.0 | 91.8k★ | P2P 连续同步 | 仅参考设计（MPL 文件级） |
| [Unison](https://github.com/bcpierce00/unison) | OCaml | GPL-3.0 | 5.6k★ | 经典双向同步 | 仅参考设计 |
| [Nextcloud desktop](https://github.com/nextcloud/desktop) | C++ | GPL-2.0 | 4.0k★ | 桌面同步客户端 | 仅参考设计 |
| [OpenCloud desktop](https://github.com/opencloud-eu/desktop) | C++ | GPL-2.0 | 260★ | Nextcloud 分支 | 仅参考设计 |
| [maestral](https://github.com/samschott/maestral) | Python | MIT | 3.3k★ | Dropbox delta 客户端 | 可参考代码 |
| [osync](https://github.com/deajan/osync) | Shell | BSD-3-Clause | 997★ | rsync 双向包装 | 可参考代码 |
| [Seafile client](https://github.com/haiwen/seafile-client) | C++ | Apache-2.0 | 538★ | 块级同步客户端 | 可参考代码 |
| [DriveDeck](https://github.com/sweatshopking/DriveDeck) | Rust | Apache-2.0 | 25★ | abraunegg 客户端的 Rust GUI | 可参考代码（UI/进程编排） |
| [drivecraft](https://github.com/fballiano/drivecraft) | Rust | Apache-2.0 | 444★ | 基于 rclone 的桌面壳 | 可参考代码（UI/进程编排） |
| `onedrive-api` | Rust | MIT | 43★ | Graph 中层绑定 | 可依赖，但无 delta |
| `graph-rs-sdk` | Rust | MIT | 172k 下载 | Graph SDK | 可依赖，但项目已有更贴合的客户端 |

> 星数和更新时间来自 GitHub/crates.io，仅用于判断活跃度，不代表质量结论。

---

## 3. OneDrive 专用项目

### 3.1 abraunegg/onedrive（D，GPL-3.0）

目前 Linux 上事实标准。官方架构文档
[`docs/client-architecture.md`](https://github.com/abraunegg/onedrive/blob/master/docs/client-architecture.md)
把状态明确分成三层：

1. OneDrive 在线状态（Graph DriveItem）；
2. 本地 SQLite（`items.sqlite3`）里的“上次成功应用”的同步基线；
3. 活的本地文件系统。

值得直接借用的设计：

- **数据库不是文件副本，而是可重建的同步基线**；`--resync` 丢弃的是基线，不是用户数据。
- **在线枚举、数据库一致性检查、本地扫描是三个不同阶段**，不能混为一谈。
- **下载是事务性的**：先写私有 `.partial`，校验后再决定是否覆盖规范路径；覆盖前先保护
  本地独有内容（`safeBackup`）。
- **远程通知只是“可能变了”的信号**，收到后仍然走完整的 delta reconciliation。
- **监控模式的四个唤醒源**：inotify、Graph WebSocket/Socket.IO、可选 webhook、定时器。
- 它自己产生的文件系统事件会被关联并忽略，避免自触发循环。
- 冲突时保留本地独有内容，而不是让“远端优先”直接覆盖。

它的 Graph 细节也很值得抄作业：

- delta 游标存在数据库里，按 `@odata.nextLink` 翻页，最后保存 `@odata.deltaLink`；
- 某些范围（单目录、共享文件夹、权威清理）不能安全使用 drive 级 delta，就退化为
  自己遍历层级，生成同样形状的 reconciliation 输入；
- 上传/下载/删除都有失败重试与限流处理；
- QuickXorHash、大小写不敏感文件名、非法字符等都在客户端做规范化。

**限制**：GPL-3.0。RunDrive 是 MIT，不能复制代码；可以阅读并在自己的实现中采用相同的
架构和规则。

### 3.2 KOneDrive（Rust，GPL-3.0-or-later）——最贴近的 Rust 蓝图

这是目前能找到的最完整的 **Rust + OneDrive 双向同步 + Files On-Demand** 实现，设计文档
质量很高（[`docs/design/sync.md`](https://github.com/kartas39/konedrive/blob/main/docs/design/sync.md)）。
它不是库，是一个完整产品（FUSE + daemon + GUI），但它的数据模型和算法可以直接借鉴：

- **每个条目一行**：`local_item_id`、云绑定、`kind`、本地版本、云端版本、上次同步版本、
  `content_presence`、`unsent_since`、冲突/暂停信息。
- **三个版本**：本地版本、云端版本、双方最后同意的版本。同步状态是推导出来的，不额外存
  “变更队列”，因此队列不会丢条目。
- **纯函数计划器**：`make_sync_plan` 不碰磁盘、网络、时钟、数据库；输入是行 + 事实
  （打开的文件、运行中的步骤、是否正在 listing），输出每个条目最多一个步骤。所有分支
  用表驱动测试，甚至对“每一行 × 每一种关系”做枚举测试和随机收敛测试。
- **每个步骤都是条件提交**：步骤携带计划时的版本，提交时只有行仍然是那些版本才写入；
  否则什么都不写，下一轮重新计划。这避免覆盖用户或云端期间做出的修改。
- **步骤记忆**：上传会话、重试时间、被占用的名字、临时改名、未决请求等，重启后仍能恢复；
  但记忆不是真相源，行变了就作废。
- **名字规则**：OneDrive 是 `Unique(LowerCaseComposed)`，大小写不敏感且规则未公开；
  客户端用保守折叠规则预测冲突，服务端拒绝时记下来，下一轮把两个名字当成一个。
- **delta 与通知**：启动时全量 listing，之后每分钟（有推送通道时 5 分钟）跑一次 delta；
  收到 socket 事件、重连或刷新时立即跑一轮。`410` 时做全量 listing 并按“没看见即删除”
  收尾。
- **冲突**：内容哈希不同就 `GiveUpBinding`，本地文件改名为冲突副本，两边都保留。
- **删除安全**：目录删除只在“云端内容都已看到且本地已删除”时才整体发送；启动时本地缺失
  的文件不会推断成云端删除。

**限制**：GPL-3.0-or-later，同样只能参考设计。它的 FUSE 部分对 RunDrive 不是必须的，
但 `sync.md` 的 §2–§8 基本就是一份可执行的规格说明。

### 3.3 jstaf/onedriver（Go，GPL-3.0）

它不是同步客户端，而是 FUSE 按需文件系统。值得参考的是：

- 用 delta 拉取元数据，按需下载内容；
- 本地元数据/内容缓存，离线可用；
- 远端变更只影响下次访问，不做主动双向同步；
- 同时修改时本地优先，避免丢本地工作。

如果 RunDrive 以后想做“Files On-Demand”而不是后台同步，这个项目的取舍很有参考价值。
但它不解决“后台双向同步”的问题。

### 3.4 rclone（Go，MIT）

rclone 的 OneDrive backend 是除 abraunegg 外最完整的 Graph 行为集合，且许可证允许借鉴
代码。它给出的关键事实（[OneDrive 文档](https://rclone.org/onedrive/)）：

- **哈希**：OneDrive Personal/Business 现在以 **QuickXorHash** 为主，SHA1 从 2023-07 起
  逐步淘汰；可显式选择 `quickxor` / `sha1` / `sha256` / `crc32` / `none`。
- **文件名**：OneDrive 大小写不敏感；`" * : < > ? \ |` 等字符不允许；首尾空格、结尾点、
  开头 `~` 需要映射；非法 UTF-8 不能进入 JSON。
- **路径长度**：整条路径（含文件名）少于 400 字符；单文件最大 250 GiB。
- **刷新令牌**：90 天不用会过期，需要重新授权。
- **版本**：每次修改（包括只改 mtime）都会产生新版本并占配额。
- **delta**：`--onedrive-delta` 用 delta 实现递归 listing；有些盘只支持从根做 delta，
  这时会列整个盘再丢弃范围外的条目。
- **pre-authenticated URL**：Business/SharePoint 从 2027-04-01 起退役；Personal 不受影响。
  RunDrive 目前只做 Personal，但代码里已经同时处理 200 和 302，方向是对的。

rclone 的 **bisync** 是“快照式双向同步”的完整参考：

- 首次 `--resync` 建立基线，之后比较两侧 listing 的差异；
- 冲突默认保留两份，命名 `.conflict1` / `.conflict2`；
- `--max-delete` 默认 50%，防止一次误判删光；
- `--check-access`、`--resilient`、`--recover`、锁文件、过滤器哈希等安全机制；
- 但它是高级命令，官方明确要求先读完整手册；社区里也有 OneDrive bisync 误删的报告。
  因此**不建议把 rclone bisync 当作 RunDrive 的引擎**，只建议借鉴它的安全阈值和冲突
  命名策略。

### 3.5 DriveDeck / drivecraft（Rust，Apache-2.0）

两者都是“Rust GUI/托盘 + 外部同步进程”的路线：

- DriveDeck 调用 abraunegg/onedrive；
- drivecraft 基于 rclone。

它们的价值在 **UX 与进程编排**：如何展示同步状态、冲突、暂停、开机启动、托盘、通知。
如果 RunDrive 决定走“外壳 + 成熟引擎”的 Plan B，这两个项目是最好的参考；但它们没有
可复用的同步内核。

---

## 4. 通用同步引擎

### 4.1 Mutagen（Go，MIT 核心）

Docker Desktop 的文件同步底座。核心在 `pkg/synchronization` 下，是 MIT；只有
`sspl/` 下的压缩和文件监听等少数包是 SSPL。

它的模型：

- 一次 session = alpha 端 + beta 端（本地目录、SSH、Docker 容器等）；
- 扫描得到 snapshot（文件、目录、符号链接、权限、mtime、内容摘要）；
- 与 **上次同步的 archive** 做三方比较，生成变更集；
- 传输用 rsync 风格的块哈希，只传差异块；
- 冲突生成 `<name>.conflict-<timestamp>-<side>`，两边都保留；
- 有 watcher、轮询、忽略规则、符号链接模式、权限传播等大量可配置行为。

对 RunDrive 的启发：

- “上次同步基线 + 两侧快照 + 三方合并”比“变更日志队列”更抗崩溃；
- 冲突命名和“问题条目”隔离值得直接采用；
- 但 Mutagen 假设两端都能执行任意文件操作和 rsync 块协议；OneDrive Graph 不提供
  rsync，只有整文件上传/下载，所以传输层不能照搬。

### 4.2 Syncthing（Go，MPL-2.0）

P2P 连续同步，块交换协议（BEP），每个文件夹维护版本向量和块索引；冲突时把其中一份改名
为 `*.sync-conflict-*`。它的强项是：

- 多端并发修改下的版本向量与冲突判定；
- 块级索引和断点续传；
- 忽略规则、权限、符号链接、扫描器节流；
- 长期运行的守护进程和 Web UI。

RunDrive 只有单账号、单本地根，不需要版本向量和多端 gossip；但“块索引 + 扫描器 +
冲突副本”的设计仍有参考价值。MPL-2.0 是文件级 copyleft，借鉴代码需要保留相应文件的
许可证，不适合直接复制进 MIT 项目。

### 4.3 Unison（OCaml，GPL-3.0）

经典的双向同步：

- 用 archive 记录上次同步的哈希；
- 比较两侧当前状态与 archive，判断“未变 / 本地变 / 远端变 / 都变”；
- 都变且内容不同时进入冲突处理；
- 传输用 rsync 算法；
- 支持交互式确认，适合“正确性优先”的场景。

它的状态转移表是很好的测试用例来源；但它是为两个可读写文件系统设计的，OneDrive 的
delta、大小写规则、上传会话都需要额外适配。

### 4.4 Nextcloud desktop / OpenCloud desktop（C++，GPL-2.0）

长期运行的桌面同步客户端，值得参考的是工程化细节：

- 每个同步根一个 journal 数据库，记录路径、etag、mtime、大小、文件 ID；
- 用服务端 etag 判断远端是否变化，避免每次下载；
- 文件监听 + 定期全量扫描；
- 冲突文件命名与冲突对话框；
- 虚拟文件（VFS）与按需下载；
- 网络错误、配额、黑名单、忽略规则、移动端同名冲突等大量边界情况。

不适合直接引用：协议是 WebDAV/Nextcloud，且 GPL。

### 4.5 maestral（Python，MIT）

Dropbox 的 delta 客户端，代码量小、结构清晰：

- Dropbox cursor（等价于 deltaLink）持久化；
- 本地 SQLite 索引；
- 下载/上传队列；
- 冲突副本；
- 文件监听。

它是“小型 delta 同步客户端”最好的可读范本之一；MIT 许可证也允许借鉴代码。缺点是不是
Rust，且 Dropbox 的 API 与 Graph 有差异。

### 4.6 osync（Shell，BSD-3-Clause）

用 rsync 做双向同步的脚本，特点是把安全机制做得很直白：

- 两次同步之间保留状态；
- 删除采用“软删除/隔离区”；
- 冲突时保留带时间戳的副本；
- 锁文件防止并发；
- 可配置的排除规则。

适合借鉴“保守默认值”和“误删保护”，不适合作为引擎。

### 4.7 Seafile client（C++，Apache-2.0）

块级同步，客户端把文件切成块、按块上传、服务端生成 commit tree。它解决的是“自有服务端 +
块协议”的问题，OneDrive 不提供这种协议，因此算法本身不适用；但它的“块级断点续传 +
本地索引”思路可以借鉴。

---

## 5. Rust 侧可用的积木

没有现成引擎，但积木很齐：

| crate | 许可证 | 用途 | 备注 |
|---|---|---|---|
| [`graph-rs-sdk`](https://crates.io/crates/graph-rs-sdk) | MIT | Graph SDK，含 delta/nextLink 分页示例 | 项目已有更可控的 `GraphClient`，不建议整体替换 |
| [`onedrive-api`](https://crates.io/crates/onedrive-api) | MIT | OneDrive Graph 中层绑定 | 无 delta/同步，仅可参考 API 建模 |
| [`rust_socketio`](https://crates.io/crates/rust_socketio) | MIT | Socket.IO 客户端，支持 WebSocket-only | 对接 Graph 的 `subscriptions/socketIo` |
| [`notify`](https://crates.io/crates/notify) | CC0-1.0 | inotify/文件监听 | 配 debounce，处理事件溢出 |
| [`rusqlite`](https://crates.io/crates/rusqlite) | MIT | SQLite 状态库 | bundled 或 system SQLite |
| [`redb`](https://crates.io/crates/redb) | MIT/Apache-2.0 | 纯 Rust 嵌入式 KV | 不想引入 C 依赖时的备选 |
| [`quickxorhash`](https://crates.io/crates/quickxorhash) | MIT/Apache-2.0 | OneDrive QuickXorHash | 只有 0.1.0，建议自己写测试或 vendor |
| [`blake3`](https://crates.io/crates/blake3) / `xxhash-rust` | 宽松 | 本地快速内容哈希 | 与 QuickXorHash 分开用 |
| [`walkdir`](https://crates.io/crates/walkdir) | MIT/Unlicense | 本地扫描 | 大目录注意节流 |
| [`filetime`](https://crates.io/crates/filetime) | MIT/Apache-2.0 | 设置 mtime | 下载后恢复时间戳 |
| [`copia`](https://crates.io/crates/copia) | MIT | rsync 风格 delta | OneDrive 不提供 rsync，当前不需要 |

`copia` 这类库看起来诱人，但 OneDrive 的上传是整文件或分块上传会话，不存在“服务端只收
差异块”的接口，所以 rsync 算法不能降低流量。**不要为了用而用。**

---

## 6. 关键技术事实（决定设计）

### 6.1 Graph delta 是同步的主干

[官方文档](https://learn.microsoft.com/en-us/graph/api/driveitem-delta?view=graph-rest-1.0)
的关键点：

- 首次 `GET /me/drive/root/delta` 枚举整个层级；之后用响应里的
  `@odata.deltaLink` 取增量。
- `@odata.nextLink` 表示还有下一页；必须一直跟到没有 `nextLink`，再保存 `deltaLink`。
- 删除的条目带 `deleted` facet；**只能按 id 跟踪**，因为 delta 不返回
  `parentReference.path`。
- **文件夹改名不会返回其子孙**；必须按 id 维护树，并在父目录改名后重算本地路径。
- 同一个条目可能在一轮里出现多次，以最后一次为准；delta 给的是“最新状态”，不是事件流。
- Consumer OneDrive 的删除项可能缺 `size`、`ctag`；不要依赖这些字段。
- `?token=latest` 只取当前 deltaLink，不枚举内容；适合“只关心未来变化”的场景。
- 用 `?token=<timestamp>` 只支持 Business/SharePoint，Personal 不支持。
- `410 Gone` 表示 token 不可用，响应会带 `resyncChangesApplyDifferences` 或
  `resyncChangesUploadDifferences`，并给出新的 nextLink；必须做全量重扫。
- 不要手工拼接、截断或重新编码 deltaLink；当作不透明字符串持久化。
- token 长期不用会失效；应保持周期性同步，而不是只在用户点“刷新”时跑。

### 6.2 实时通知：Graph 的 Socket.IO 端点

这是 2025–2026 年很实用、但容易被忽略的能力：

```http
GET /me/drive/root/subscriptions/socketIo
```

返回一个 `notificationUrl`（Socket.IO endpoint）。用 WebSocket-only 方式连接，监听
`notification` 事件；事件只表示“有变化”，收到后仍然跑 delta。
[官方文档](https://learn.microsoft.com/en-us/graph/api/subscriptions-socketio?view=graph-rest-1.0)
明确支持 delegated personal account，最小权限 `Files.Read`。

abraunegg/onedrive 在 2026 年已经把 webhook 换成了这套 WebSocket/Socket.IO 通知，并保留
定时轮询作为兜底。Rust 侧可以用 `rust_socketio`（支持 Socket.IO v5 / Engine.IO v4 和
WebSocket-only transport）。

风险：

- 端点/协议可能变化，必须能降级为纯轮询；
- 断线重连、重复事件、事件丢失都要容忍；
- 不建议把它当作唯一变更来源。

### 6.3 内容相等不能只看 mtime

- 服务器提供 `file.hashes.quickXorHash`；本地可以计算同种哈希。
- `cTag` 表示内容版本，`eTag` 表示元数据版本；上传时可以用 `If-Match` 做条件更新，
  412 表示期间被改过。
- mtime 只能做快速路径：时区、精度（1 秒）、编辑器“先写临时文件再 rename”都会造成
  mtime 变了但内容没变，或反过来。
- 推荐：`size + quickXorHash` 判断内容；`mtime` 只用于避免无谓哈希。

### 6.4 文件名与路径规则

- 大小写不敏感，`Hello.txt` 与 `hello.txt` 是同一个名字；本地 ext4 允许两者共存，
  同步时必须检测并改名/冲突。
- 非法字符：`" * : < > ? \ |`；首尾空格、结尾 `.`、开头 `~` 需要处理。
- 整条路径 < 400 字符；单文件 ≤ 250 GiB。
- 本地文件名可能是非 UTF-8；Graph JSON 只接受 UTF-8，必须跳过或转码。
- 这些规则会影响“计划器”的可行性判断：一个本地文件可能**根本无法上传**，要明确告诉
  用户，而不是无限重试。

### 6.5 冲突与删除安全

推荐默认策略（与 KOneDrive / abraunegg / rclone 一致）：

- **冲突永远保留两份**：`name.conflict-<timestamp>-<local|remote>.<ext>`；
- **不自动删除**：远端删除先移到本地回收站/隔离区，或至少记录可恢复副本；
- **首次全量枚举不做删除推断**：没看见的条目不等于被删除；
- **启动时本地缺失的文件不推断为远端删除**：可能只是没挂载/没同步；
- **批量删除阈值**：单轮删除超过一定比例时暂停并要求确认（rclone 默认 50%）；
- **条件提交**：上传前带 `If-Match`，提交前检查本地行版本是否仍是计划时的版本。

### 6.6 令牌与配额

- refresh token 90 天不用会过期（rclone 文档）；同步引擎需要处理
  `invalid_grant` 并引导重新登录。
- 每次上传/改 mtime 都会产生新版本并占配额；同步引擎不应频繁“touch”远端文件。
- 429/503 必须遵守 `Retry-After`；并发不要超过现有队列的 3 个。
- Personal 账号不受 2027 pre-authenticated URL 退役影响，但代码应继续同时处理 200/302。

---

## 7. 对 RunDrive 的建议架构

### 7.1 分层

```text
domain/sync.rs
  SyncItemId, SyncRoot, ItemVersion, ContentVersion, Place,
  SyncRow, SyncStep, Conflict, SyncFault, ...

application/sync/
  ports.rs        SyncGateway, SyncStateStore, LocalScanner, FileWatcher
  plan.rs         纯函数 plan(input) -> Vec<SyncStep>
  engine.rs       SyncEngine：循环、唤醒、暂停、取消、状态发布
  usecases.rs     StartSync, StopSync, Rescan, ResolveConflict, ...

infrastructure/sync/
  store.rs        SQLite（WAL，单写线程，迁移）
  graph.rs        delta / get_item / move / delete / update / upload
  scan.rs         walkdir + notify + 自写事件过滤
  watcher.rs      notify/debounce，溢出时全量重扫

ui/app/sync.rs    同步根设置、状态、冲突列表
ui/views/sync.rs  同步页
```

不要新建 `crates/sync`。当前五个 crate 的边界已经够用，新增 crate 会牵动 workspace
清单、架构测试和文档；等引擎超过几千行再考虑拆分。

### 7.2 状态库

建议 SQLite（`rusqlite`，WAL）：

```sql
CREATE TABLE items (
  local_id      INTEGER PRIMARY KEY,
  cloud_id      TEXT UNIQUE,
  parent_id     INTEGER REFERENCES items(local_id),
  kind          TEXT NOT NULL,          -- file | dir
  name          TEXT NOT NULL,
  local_size    INTEGER,
  local_mtime   INTEGER,
  local_hash    BLOB,
  cloud_size    INTEGER,
  cloud_mtime   INTEGER,
  cloud_hash    BLOB,
  cloud_ctag    TEXT,
  synced_size   INTEGER,
  synced_mtime  INTEGER,
  synced_hash   BLOB,
  synced_name   TEXT,
  synced_parent INTEGER,
  presence      TEXT NOT NULL,          -- present | missing | partial
  unsent_since  INTEGER,
  conflict      TEXT,
  last_error    TEXT
);

CREATE TABLE meta (
  key   TEXT PRIMARY KEY,
  value TEXT NOT NULL
);  -- delta_link, root_cloud_id, schema_version, sync_root, ...
```

关键点：

- 根目录固定为 `local_id = 1`；
- 名字同时存原始字节和折叠后的比较键（大小写/Unicode）；
- `unsent_since` 由代码或触发器维护，表示本地版本与 synced 版本不同；
- deltaLink 单独存，只有整轮翻页成功后才更新；
- 上传会话 URL、过期时间、已提交字节数另表存，供崩溃后续传；
- 所有写操作走一个写线程/连接，读连接可以并发。

### 7.3 计划器

把“决策”和“执行”分开：

```rust
fn plan(input: &PlanInput) -> Vec<SyncStep>;
```

`PlanInput` 只包含：

- 一批行的快照（有界）；
- 每行的本地版本、云端版本、synced 版本；
- 运行中的步骤、打开的文件、是否正在 listing；
- 重试时间、已知的名字占用、配额状态。

`SyncStep` 是枚举：

```text
MakeDirectory, SendNewFile, SendContent, SendMove, SendRemoval,
TakeCloudContent, TakeCloudPlace, RenameToConflict, MergeItems,
DownloadContent, HashLocalContent, Wait, Fault
```

测试方式：

- 每个“本地状态 × 云端状态”单元格一个测试；
- 对每个条目与每种关系（父子、同名、交换名、目录移入子树）做枚举测试；
- 随机在两侧制造变更，跑到没有步骤为止，检查不变量（收敛测试）；
- 崩溃注入：在步骤执行前/后、提交前/后各杀一次，重启后必须回到可继续状态。

### 7.4 执行循环

```text
loop {
  wait_for(wake: 行变化 | delta 页 | 步骤完成 | 定时器 | 用户操作);
  if paused { continue; }
  let rows = store.read_bounded_snapshot();
  let steps = plan(&rows, facts);
  run_ready_steps(steps);   // 每步条件提交
}
```

- 同一轮里每个条目最多一个步骤；
- 上传/下载共享现有传输队列的并发上限；
- 步骤在锁外执行，提交在短事务里做版本检查；
- 任何 `409` / `412` / `410` 都回到“重新计划”，不在步骤内死循环；
- 429 暂停发送，遵守 `Retry-After`，不消耗重试次数。

### 7.5 文件监听

- 用 `notify` 监听同步根，debounce 1–2 秒；
- 记录自己写入产生的路径/时间窗口，忽略自触发事件；
- inotify 溢出/队列丢失时，标记“需要全量扫描”；
- 启动时先做一次本地扫描，再开始 delta；
- 网络盘/NFS 不可靠，文档里明确“只保证本地盘”。

### 7.6 实时通知

- 登录后 `GET /me/drive/root/subscriptions/socketIo`；
- 用 `rust_socketio` 以 WebSocket-only 连接；
- 收到 `notification` 只设置“需要跑 delta”；
- 断线指数退避重连，连续失败则降级为 60 秒轮询；
- 应用退出/切换账号时关闭连接；
- 该功能做成可关闭的选项，默认开启但永远保留轮询兜底。

---

## 8. 分阶段路线图

### S0：只读镜像（remote → local）

- 新状态库 + delta 全量/增量；
- 远端新增/修改 → 下载到 `.partial` → 校验 → 原子 rename；
- 远端删除 → 移到本地隔离区（不直接删）；
- 双向同步开关先关闭；
- 验证：首轮全量、后续增量、410 重扫、429、断网恢复。

### S1：本地上传

- 本地新增/修改 → 简单上传或上传会话；
- 本地删除 → 远端删除（带阈值和确认）；
- 用 `If-Match` / cTag 防覆盖；
- 上传会话持久化，崩溃后续传；
- 验证：大文件、限流、取消、重启续传、会话 404 重开。

### S2：双向与冲突

- 三方版本比较 + 纯计划器；
- 冲突副本、目录改名、移动、交换名；
- 删除/改名/内容变更的组合；
- 条件提交与步骤记忆；
- 验证：枚举测试、随机收敛测试、崩溃注入。

### S3：实时与体验

- inotify + Socket.IO 通知；
- 同步状态页、冲突列表、暂停/恢复；
- 托盘显示同步状态；
- 带宽/并发设置；
- 验证：长时间运行、休眠唤醒、网络切换。

### S4：选择性同步 / 按需下载

- 只同步指定子目录；
- 或做 FUSE/按需占位（参考 KOneDrive/onedriver）；
- 这一阶段才需要认真考虑 FUSE 与 GPUI 的进程模型。

粗略量级（单人、带测试）：S0 1–2 周，S1 1–2 周，S2 3–5 周，S3 1–2 周，
S4 视方案 3–6 周。真正的时间大头在 S2 的边界情况和测试，而不是 API 调用。

---

## 9. 不建议的路线

1. **把 rclone bisync 当库嵌入**：它是 Go 二进制，配置/token/进程都要另管；官方把它标为
   高级命令，OneDrive 上出现过误删报告。
2. **把 abraunegg/onedrive 当 sidecar**：DriveDeck 已证明可行，但那样 RunDrive 只是
   另一个 GUI，且要处理 GPL 进程分发、两套配置、两套日志和两套状态。
3. **直接搬 KOneDrive 代码**：GPL-3.0-or-later，与 MIT 不兼容；只能参考设计。
4. **用 rsync/`copia` 做云端增量**：OneDrive 没有 rsync 服务端协议，省不了流量。
5. **只靠 mtime 判断变化**：会漏掉“内容变了但时间没变”和“时间变了但内容没变”。
6. **把 delta 的“没看见”直接当删除**：首次枚举、410 重扫、权限变化、离线都会误删。
7. **在 UI 线程跑同步**：会重演当前项目已经避免的阻塞问题；所有 IO 继续走 Tokio 运行时
   和事件通道。
8. **多轮 delta 并发**：会打乱游标顺序；同一时刻只允许一个 listing cycle。

---

## 10. 许可证结论

| 想做的事 | 是否允许 |
|---|---|
| 阅读 abraunegg / KOneDrive / onedriver / Nextcloud / Unison 的设计并自己实现 | 允许（思想不受版权保护） |
| 复制这些项目的代码进 MIT 的 RunDrive | 不允许（GPL） |
| 复制 rclone / Mutagen / maestral / osync 的代码 | 允许，需保留版权/许可证声明 |
| 依赖 `graph-rs-sdk` / `onedrive-api` / `rust_socketio` / `notify` / `rusqlite` | 允许（MIT/ Apache / CC0） |
| 依赖 `copia` | 允许，但当前场景不需要 |
| 把 Syncthing 的代码复制进来 | 需要按 MPL-2.0 保留对应文件的许可证，不建议 |

如果未来想直接复用 GPL 代码，唯一干净的办法是给 RunDrive 换 GPL 兼容许可证；这需要
产品层面的明确决策，不应由实现顺手决定。

---

## 11. 参考链接

**OneDrive / Graph**

- [driveItem: delta (v1.0)](https://learn.microsoft.com/en-us/graph/api/driveitem-delta?view=graph-rest-1.0)
- [Use delta query to track changes](https://learn.microsoft.com/en-us/graph/delta-query-overview)
- [Get websocket endpoint (Socket.IO)](https://learn.microsoft.com/en-us/graph/api/subscriptions-socketio?view=graph-rest-1.0)
- [Graph throttling guidance](https://learn.microsoft.com/en-us/graph/throttling)
- [rclone Microsoft OneDrive backend](https://rclone.org/onedrive/)
- [rclone bisync manual](https://rclone.org/bisync/)

**实现参考**

- [abraunegg/onedrive client architecture](https://github.com/abraunegg/onedrive/blob/master/docs/client-architecture.md)
- [KOneDrive sync design](https://github.com/kartas39/konedrive/blob/main/docs/design/sync.md)
- [jstaf/onedriver](https://github.com/jstaf/onedriver)
- [Mutagen](https://github.com/mutagen-io/mutagen)
- [Syncthing](https://github.com/syncthing/syncthing)
- [Unison](https://github.com/bcpierce00/unison)
- [Nextcloud desktop](https://github.com/nextcloud/desktop)
- [maestral](https://github.com/samschott/maestral)
- [osync](https://github.com/deajan/osync)
- [DriveDeck](https://github.com/sweatshopking/DriveDeck)
- [drivecraft](https://github.com/fballiano/drivecraft)

**Rust crates**

- [graph-rs-sdk](https://crates.io/crates/graph-rs-sdk)
- [onedrive-api](https://crates.io/crates/onedrive-api)
- [rust_socketio](https://crates.io/crates/rust_socketio)
- [notify](https://crates.io/crates/notify)
- [rusqlite](https://crates.io/crates/rusqlite)
- [quickxorhash](https://crates.io/crates/quickxorhash)
- [copia](https://crates.io/crates/copia)
