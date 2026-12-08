# GitHub Actions 发布草稿

这两份 YAML 放在 `docs/release/ci-draft/`，供发布前审阅。启用 Actions、安装工作流、推送发布标签和公开 GHCR 包都须先取得用户明确同意。

| 草稿 | 启用后的行为 |
| --- | --- |
| [ci.yml](ci.yml) | push 或 PR 时检查 Rust 格式、运行 Clippy 和工作区测试，并用 Node.js 22 安装、构建和运行前端单元测试。Rust 环境沿用 Dockerfile 的 Debian Bookworm，安装 libvips、libarchive 和 Python 3，并用同版本、同校验值的 PDFium 运行原生 PDF 测试。 |
| [docker-publish.yml](docker-publish.yml) | 推送 `v*` 标签时，用 Buildx 和 QEMU 构建 `linux/amd64`、`linux/arm64` 镜像并推送至 `ghcr.io/st666xiao/komos`。使用 GitHub 自动提供的 `GITHUB_TOKEN`。无连字符的版本标签（如 `v1.2.3`）也会更新 `latest`。Docker Hub 发布步骤保持注释。 |

## 获准后的启用步骤

1. 在目标仓库的 **Settings → Actions → General** 启用 Actions，确认允许使用草稿引用的 Actions。 [GitHub Actions 仓库设置](https://docs.github.com/en/repositories/managing-your-repositorys-settings-and-features/enabling-features-for-your-repository/managing-github-actions-settings-for-a-repository)
2. 将获准启用的 YAML 复制到目标仓库的 `.github/workflows/`，提交并推送。先验证 CI 的 push 和 PR 运行结果。发布工作流启用后，推送 `v*` 标签就会开始构建并推送镜像。
3. 确认 GHCR 包与目标仓库关联。如果包已存在，检查 **Package settings → Manage Actions access**，为目标仓库授予写权限。发布后在包设置核对可见性。经用户另行同意公开后，将包设为 **Public** 并验证匿名拉取。 [GHCR 发布](https://docs.github.com/en/actions/tutorials/publish-packages/publish-docker-images) · [包的访问权限和可见性](https://docs.github.com/en/packages/learn-github-packages/configuring-a-packages-access-control-and-visibility)

## 发布前待确认

- TODO(确认) 在目标 Actions 环境验证格式检查、Clippy、Rust 测试和前端构建及单元测试。
- TODO(确认) 验证 amd64 和 arm64 镜像的构建、启动、持久化、PDF 阅读及 GHCR 拉取。
- 项目已采用 MIT 许可证。TODO(确认) 核对第三方声明，并确认发布镜像如何提供项目 `LICENSE` 和适用的第三方声明。现有 `NOTICE` 载有 hadc188/reader 的 MIT 声明，Dockerfile 已复制 PDFium 许可证。

## Opus 审查意见（2026-12-08）

- **Rust 测试会红 2 条**：`a15_home_art`、`m9_themes` 在 libvips 8.15 上一直失败（4080 WSL 和 main 一样）；Bookworm 的 libvips 是 8.14，没验证过。启用前先在 Bookworm 容器里跑一遍，要么修测试，要么在 CI 里先跳过这两条并写明原因。
- **arm64 用 QEMU 编 Rust 很可能太慢**：M8 起 wasmtime/cranelift 编译吃内存，在 Mac colima 上要单线程加交换文件才编得过。QEMU 模拟下可能超过 Actions 单任务 6 小时上限。建议改成矩阵：amd64 在 `ubuntu-24.04`、arm64 在 GitHub 的原生 arm 运行器（`ubuntu-24.04-arm`，公开仓库免费）上分别构建，再用 `docker buildx imagetools create` 合成多架构清单。
- e2e（Playwright 8 视口）没放进 CI：全量要 1,400 多条、依赖合成书库，先不放；以后可以加一个手动触发的工作流。
- Action 版本号是 Codex 按 2026-12 查到的主版本写的，启用前再核对一次。
