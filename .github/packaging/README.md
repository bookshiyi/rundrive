# .github/packaging

CI 和发布相关的脚本、静态资源。运行时业务代码不依赖这里。

| 路径 | 用途 |
| --- | --- |
| `linux/package.sh` | 把一个 Linux 二进制打成 `rundrive-<target>.tar.gz` |
| `linux/rundrive.desktop` | 归档内的 XDG 桌面入口（`Exec=rundrive`） |
| `linux/INSTALL.txt` | 归档内的安装/配置/依赖说明 |
| `release/check-version.sh` | 读取 workspace 版本；校验 tag 与该版本一致 |
| `release/gen_manifest.py` | 由 `dist/` 里的两个 Linux 归档生成 `latest.json`（含 SHA-256） |
| `release/verify_manifest.py` | 验发布后的 `latest.json` 版本、digest 和资产可达性 |
| `release/verify-published.sh` | 用客户端实际访问的稳定 URL 轮询验证发布结果 |

命名约定：

- artifact 与归档名统一使用 target triple，例如
  `rundrive-x86_64-unknown-linux-gnu.tar.gz`，发布时不再重命名。
- 发布构建/打包逻辑放在脚本里；workflow 另外内联生成 `SHA256SUMS`、
  构建来源证明，并调用 GitHub Release action。
- 每个 `v*` Release 额外上传 `latest.json`；客户端通过
  `https://github.com/bookshiyi/rundrive/releases/latest/download/latest.json`
  检查更新，不调用 GitHub API，也不需要身份验证。
- Release 说明由 GitHub 自动生成，另加一段固定的安装/平台说明。

使用这些文件的 workflow：

- `.github/workflows/integrity.yml`：fmt + clippy + doc + test + Wayland feature 检查
- `.github/workflows/build.yml`：多平台矩阵（Linux 门禁，Windows/macOS 冒烟）
  与 Linux release 打包
- `.github/workflows/ci.yml`：分支/PR 验证
- `.github/workflows/release.yml`：`v*` 标签发布
