# .github/packaging

CI 和发布相关的脚本、静态资源。运行时业务代码不依赖这里。

| 路径 | 用途 |
| --- | --- |
| `metadata.py` | Linux 打包共享元数据：目标架构、依赖、文件布局、tar 文件清单 |
| `linux/package.sh` | 把一个 Linux 二进制打成 tar.gz、deb、rpm、Arch 包和 AppImage |
| `linux/prepare_linux_package.py` | 由 `metadata.py` 生成 nfpm 配置/pkgroot 与 AppImage AppDir |
| `linux/install-tools.sh` | 下载固定版本的 nfpm 与 appimagetool（带 SHA-256 校验） |
| `linux/io.github.bookshiyi.rundrive.desktop` | XDG 桌面入口（`Exec=rundrive`，`Icon=rundrive`，与 `APP_ID`/`StartupWMClass` 一致） |
| `linux/rundrive.png` / `.svg` | 256×256 PNG 打包图标与 SVG 源文件（打包脚本使用 PNG） |
| `linux/INSTALL.txt` | 归档内的安装/配置/依赖说明 |
| `aur/gen_pkgbuild.py` | 由两个 Linux tar.gz 生成 `PKGBUILD` 和 `.SRCINFO`：稳定版为 `rundrive-bin`，Nightly 为 `rundrive-nightly-bin` |
| `aur/publish.sh` | 提交并推送 `PKGBUILD`/`.SRCINFO` 到 AUR |
| `aur/setup-ssh.sh` | 根据 `AUR_SSH_PRIVATE_KEY` 与 `AUR_KNOWN_HOSTS` 配置 AUR SSH key/known_hosts/config（缺少主机密钥时失败，不扫描） |
| `release/check-version.sh` | 读取 workspace 版本；校验 `Cargo.lock` 中 workspace crate 版本与 tag 一致 |
| `release/gen_manifest.py` | 由两个 Linux tar.gz 生成 `latest.json`（稳定版/Nightly 共用，含 SHA-256） |
| `release/verify_manifest.py` | 验发布后的 `latest.json` 版本、digest 和资产可达性 |
| `release/verify-published.sh` | 用客户端实际访问的稳定 URL 轮询验证发布结果 |
| `release/verify-url.sh` | 稳定版/Nightly 共用的清单发布轮询验证脚本 |
| `nightly/marker.sh` | Nightly Release body 里“已成功构建”标记的读写 |
| `nightly/resolve-nightly.sh` | 判断 main 是否有新提交并计算 nightly 版本号 |
| `nightly/publish-nightly.sh` | 创建/替换滚动 `nightly` 预发布 Release |
| `nightly/version-archives.sh` | 把 Nightly 构建产出的未带版本 tar.gz 重命名为带完整版本号的文件名 |
| `nightly/mark-nightly.sh` | 线上回验成功后写入构建提交标记 |
| `tests/test_packaging.py` | 打包元数据/清单/PKGBUILD/Nightly/AUR/Tooling 脚本测试 |

## 常用脚本参数与环境变量

| 入口 | 参数 / 环境变量 |
| --- | --- |
| `linux/package.sh` | `<target-triple> <binary> [out-dir]`；`RUNDRIVE_ARCHIVES_ONLY=1` 只产 tar.gz；`RUNDRIVE_BUILD_VERSION` 覆盖版本；`SOURCE_DATE_EPOCH` 固定归档时间 |
| `metadata.py` | `target-shell`、`tarball-files`、`desktop-file`、`update-targets` |
| `release/check-version.sh` | `<tag>`；读取 workspace 版本并校验 `Cargo.lock` |
| `release/gen_manifest.py` | `<dist> <version> <tag> <owner/repo>` |
| `release/verify-url.sh` | `<manifest-url> <expected-version> <expected-tag>` |
| `aur/gen_pkgbuild.py` | `<dist> <version> <out> [owner/repo]` |
| `nightly.yml` 手动触发 | 可选输入 `force=true` 跳过“有新提交”检查 |

## Linux 产物

每次 `v*` Release 为 x86_64 和 aarch64 生成：

- `rundrive-<target>.tar.gz`：便携包，同时也是应用内更新使用的格式；
- `rundrive_<version>_<arch>.deb`；
- `rundrive-<version>-1.<arch>.rpm`；
- `rundrive-<version>-1-<arch>.pkg.tar.zst`（Arch Linux）；
- `rundrive-<version>-<arch>.AppImage`；
- `SHA256SUMS`、`latest.json` 与 SLSA 构建来源证明。

命名约定：

- artifact 与 tar.gz 归档名统一使用 target triple，例如
  `rundrive-x86_64-unknown-linux-gnu.tar.gz`，发布时不再重命名。
- `latest.json` 只引用两个 tar.gz 归档；其他安装包不参与应用内更新。
- 发布构建/打包逻辑放在脚本里；workflow 另外内联生成 `SHA256SUMS`、
  构建来源证明，并调用 GitHub Release action。
- 每个 `v*` Release 额外上传 `latest.json`；客户端通过
  `https://github.com/bookshiyi/rundrive/releases/latest/download/latest.json`
  检查稳定版更新，不调用 GitHub API，也不需要身份验证。
- Nightly 使用固定 tag `nightly`（prerelease、不占最新正式版指针），版本号为
  `X.Y.Z-nightly.YYYYMMDD.RUN`，资产按版本号命名；每次发布替换旧版本，但保留
  上一个版本作为宽限期。清单地址是
  `https://github.com/bookshiyi/rundrive/releases/download/nightly/latest.json`。
  Nightly 只上传 x86_64/aarch64 两个 tar.gz、`SHA256SUMS` 和 `latest.json`
  （不发布 deb/rpm/Arch 包或 AppImage）。
- `gen_manifest.py` 接收 `<dist> <version> <tag> <owner/repo>`，稳定版与
  Nightly 共用同一份清单生成逻辑。

## AUR 发布

Nightly 每天 UTC 00:00 自动构建后，`nightly.yml` 的 `aur` job 会生成
`rundrive-nightly-bin` 的 `PKGBUILD`/`.SRCINFO` 并推送到
`ssh://aur@aur.archlinux.org/rundrive-nightly-bin.git`。Nightly 的 Arch
`pkgver` 会从 `X.Y.Z-nightly.YYYYMMDD.RUN` 规范化为
`X.Y.Z.nightly.YYYYMMDD.RUN`，source 指向滚动 `nightly` Release 里带版本号
的 tar.gz 资产。只有 Nightly Release 和 AUR 都成功后，`mark` job 才写入
构建提交标记。

正式版 `rundrive-bin` 由 `release.yml` 的 `aur` job 在推送 `v*` tag 时发布；
不会从日常分支、PR 或 Nightly 触发。

需要的仓库 Secret（Settings → Secrets and variables → Actions）：

| Secret | 说明 |
| --- | --- |
| `AUR_USERNAME` | AUR 用户名；也用作 git 提交作者名 |
| `AUR_EMAIL` | git 提交作者邮箱 |
| `AUR_SSH_PRIVATE_KEY` | 已添加到 AUR 账号的 SSH 私钥（完整 PEM/OpenSSH 内容） |
| `AUR_KNOWN_HOSTS` | 固定 AUR 主机密钥（如 `ssh-keyscan aur.archlinux.org` 的输出）；配置私钥时必填 |

如果 `AUR_SSH_PRIVATE_KEY` 为空，job 会跳过并输出 notice，不影响 GitHub
Release。如果配置了 `AUR_SSH_PRIVATE_KEY` 但缺少 `AUR_KNOWN_HOSTS`，发布步骤
会明确报错失败：SSH 主机密钥必须在 secret 中固定，发布时不会回退到
`ssh-keyscan`。

使用这些文件的 workflow：

- `.github/workflows/integrity.yml`：fmt + 打包脚本测试 + clippy + doc + test
  + CPUI dependency 检查
- `.github/workflows/build.yml`：Linux x86_64/aarch64 构建；release 时打包
  所有 Linux 格式
- `.github/workflows/ci.yml`：分支/PR 验证（integrity 与多架构 build 并行）
- `.github/workflows/release.yml`：`v*` 标签发布、校验与稳定版 `rundrive-bin` AUR 推送
- `.github/workflows/nightly.yml`：每天 UTC 00:00/手动 Nightly 构建，先经过 integrity 门禁，再滚动发布与 `rundrive-nightly-bin` AUR 推送
