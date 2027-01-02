# SSH Channels Hub Release Guide / 发版手册

> English | [中文](#中文)

## English

This guide is for repository maintainers. For installation and usage, see the
[README](../README.md). For development details, see
[Architecture](./architecture.md) and [Module design](./modules.md).

### 1. Overview

Releases have two stages: local `cargo release` updates the version and changelog, creates the
commit and tag, and pushes them; CI reacts to the `v*` tag, verifies and builds
the project, creates the GitHub Release, and publishes to crates.io and PyPI.

```text
Local: cargo release patch --execute
  |- update Cargo.toml, Cargo.lock and CHANGELOG.md
  |- commit "release: 0.2.1"
  |- tag v0.2.1
  `- push branch and tag
             |
GitHub Actions build.yml
  |- preflight
  |- verify-tag (check the version and extract CHANGELOG.md notes)
  |- lint (fmt, clippy, tests)
  |- build (Linux, macOS, Windows)
  |- wheels (Linux, macOS, Windows)
  |- release (archives and checksums)
  |- publish (crates.io)
  `- publish-pypi (OIDC)
```

`release`, `publish`, and `publish-pypi` depend on successful lint and tag
verification. Maturin reads the PyPI version from `Cargo.toml`, so
`cargo release` remains the single version source.

### 2. One-time setup

#### 2.1 Install release tools

```bash
cargo install cargo-release --version 1.1.2 --locked
cargo install git-cliff --version 2.14.2 --locked
```

Use Python 3.11+ and a full Git checkout with tags. Check both tools on PATH before running a release.

#### 2.2 Configure the crates.io token

1. Create a token at <https://crates.io/settings/tokens> with `publish-update`
   permission, plus `publish-new` for the first release, restricted to
   `ssh-channels-hub`.
2. Add it to the GitHub repository Actions secrets as
   `CARGO_REGISTRY_TOKEN`.

This is required only for initial setup and token rotation.

#### 2.3 Configure the PyPI Trusted Publisher

PyPI uses OIDC instead of a long-lived token:

1. Create a GitHub environment named `pypi`.
2. At <https://pypi.org/manage/account/publishing/>, add a pending publisher:
   - Project: `ssh-channels-hub`
   - Owner: `maoXyzt`
   - Repository: `ssh-channels-hub`
   - Workflow: `build.yml`
   - Environment: `pypi`
3. The first successful release converts it to a regular publisher.

If this setup is missing, only `publish-pypi` fails. Correct it and rerun that
job without creating another tag.

### 3. Pre-release checks

#### 3.1 Use conventional commits

`git-cliff` builds release notes from commits since the current manifest version’s tag:

| Prefix | Group | Included |
|---|---|---|
| `feat:` | Features | yes |
| `fix:` | Bug Fixes | yes |
| `perf:` | Performance | yes |
| `refactor:` | Refactor | yes |
| `docs:` | Documentation | yes |
| `chore:` | Miscellaneous | no |
| `ci:` | CI/CD | no |
| Other | - | no |

See [cliff.toml](../cliff.toml) for grouping rules. Include important changes
that lack a recognized prefix in the manual notes below.

#### 3.2 Update CHANGELOG.md

1. Review the changes since the last published GitHub Release. Fetch tags and
   replace both example versions with the actual previous and target versions.
2. Add upgrade instructions, breaking changes and usage examples under
   `## [Unreleased]` in [CHANGELOG.md](../CHANGELOG.md). Use `###` subheadings.
   Leave the version and date to the release hook. Commit and merge these notes
   before releasing. For a retry, include any changes missing from the last
   published GitHub Release.
3. Preview the combined entry. Compare it with the commit list and avoid
   repeating the automatic bullets. An empty release entry blocks publication.

```sh
git fetch --tags
git log --oneline v0.9.1..HEAD
python3 scripts/changelog.py preview 0.10.0
```

The [hook](../scripts/changelog.py) runs git-cliff over the previous manifest
tag through HEAD, ignoring intermediate tags. It appends the generated groups
to the manual notes. Only an executed release writes the new dated section and
resets Unreleased. CI checks the latest section against the tag and uses that
section verbatim as the GitHub Release body. A mismatch blocks all three
publication jobs.

#### 3.3 Run lint and tests locally

```bash
python3 -B -m unittest discover -s scripts
cargo fmt --all -- --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
```

#### 3.4 Optional publish dry run

```bash
cargo publish --dry-run --locked --registry crates-io
```

CI runs this check for pull requests and manual dispatches. Ordinary branch
pushes skip it; release tag pushes run the actual publish job.

On pull requests the macOS and Windows build jobs also validate their
wheels, so each platform queues once. Linux runs the manylinux wheel build
separately. Tags and manual runs keep three independent wheel jobs with
artifact uploads. A failed release wheel can be retried on its own.

### 4. Release procedure

#### 4.1 Switch to the release branch

Merge the PRs intended for this release into `main` before continuing. Update the local branch and inspect the commits since the last release. Replace `v0.8.0` below with the last published release tag.

```bash
git switch main
git pull --ff-only --prune
git status --short --branch
git log --oneline v0.8.0..HEAD
```

Confirm that the working tree is clean, `main` matches `origin/main` and the log includes every intended merge or squash commit before tagging.

#### 4.2 Preview the release

Without `--execute`, these commands are dry runs:

```bash
cargo release patch          # 0.2.0 -> 0.2.1
cargo release minor          # 0.2.0 -> 0.3.0
cargo release 1.0.0          # exact version
```

Confirm that the preview reports it would show the combined notes, update both Cargo files and CHANGELOG.md, create
`release: <new-version>`, tag `v<new-version>`, and push to `origin`.

#### 4.3 Execute

Run the command you previewed in 4.2 with `--execute` added. For a retry, preview the exact unused version first (for example, `cargo release 0.2.2` if `v0.2.1` failed). Replace `0.2.2` below with that same version.

```bash
cargo release 0.2.2 --execute
```

This updates `Cargo.toml`, `Cargo.lock` and `CHANGELOG.md`, commits, creates an annotated tag,
and pushes the branch and tags.

#### 4.4 Monitor CI

Watch the [build workflow](https://github.com/maoXyzt/ssh-channels-hub/actions).
The publishing jobs run independently once their dependencies pass. Confirm the GitHub Release archives and checksums, the new
[crates.io version](https://crates.io/crates/ssh-channels-hub), and the new
[PyPI version](https://pypi.org/project/ssh-channels-hub/).

Compare the published notes with `python3 scripts/changelog.py extract 0.10.0`
in the tagged checkout, substituting the released version.

Download the three archives and checksum files to an empty directory. Each
build verifies its checksum and checks for LF line endings before upload.
On macOS run `shasum -a 256 -c *.sha256`. On Linux run `sha256sum -c *.sha256`.
For the Windows checksum in v0.10.0, strip the carriage return before checking
on macOS with `tr -d '\r' < ssh-channels-hub-x86_64-pc-windows-msvc.zip.sha256 | shasum -a 256 -c -`.

### 5. Release safeguards

| Risk | Safeguard |
|---|---|
| Tag and manifest versions differ | `cargo release` creates both; `verify-tag` checks them again |
| Unexpected publish during `cargo release` | `[package.metadata.release].publish = false` disables its local publish step; `[package].publish` remains unset so CI can run `cargo publish` |
| One platform fails after publication | Publish jobs depend on all builds or wheels |
| Formatting, clippy, or tests fail | Release and publish jobs depend on `lint` |
| Package metadata regresses | Pull requests and manual workflow runs execute `publish-dry-run`; release tags execute `publish` |
| Branch and tag trigger duplicate builds | `preflight` skips the duplicate release commit run |
| PyPI token leaks | PyPI uses OIDC Trusted Publisher |

### 6. Troubleshooting

#### `publish` reports `crate version is already uploaded`

crates.io versions are immutable. Bump to a new version. Check GitHub and PyPI independently for a partial release.

#### `verify-tag` fails

Check the manifest at the tagged commit and compare it with the tag. Replace the example version with the failing tag. Verify the release and both registries before deciding how to recover. Preserve published tags. If any artifact shipped, follow section 4 with a fresh version. If nothing shipped, leave the mismatched tag untouched and choose a higher unused version for the retry. Check that the preview in section 4.2 proposes a new tag and that the version is free in both registries.

```bash
git show v0.2.1:Cargo.toml | grep '^version'
git show --no-patch v0.2.1
```

#### Release notes are empty or omit a commit

Check `git log --oneline v<prev>..HEAD` against the prefixes in section 3.1.
Add missing entries under Unreleased before publishing. After publication,
record corrections in the next version and preserve the published tag.

#### `lint` fails on a clippy rule

Fix the code or add a justified local lint configuration. Do not weaken
`-D warnings` to bypass the release gate.

#### `publish-pypi` reports `invalid-publisher` or 401

Verify the PyPI project, owner, repository, workflow, and environment values,
then rerun only `publish-pypi`.

#### `publish-pypi` reports `File already exists`

PyPI files are immutable. Bump the version and publish again.

### 7. Withdrawing a release

Check the exact version first. This example yanks a crates.io version. The commented command reverses the yank.

```bash
cargo yank --version 0.2.1
# cargo yank --version 0.2.1 --undo
```

On the [PyPI releases page](https://pypi.org/manage/project/ssh-channels-hub/releases/), select **Options → Yank** for the affected version, give the reason and confirm. See [PyPI yanking](https://docs.pypi.org/project-management/yanking/).

Keep the Git tag. [Edit the GitHub Release](https://docs.github.com/en/repositories/releasing-projects-on-github/managing-releases-in-a-repository#editing-a-release) to describe the withdrawal and link the replacement. Mark the replacement as latest. If there is no replacement yet, mark the withdrawn release as a pre-release. Verify that it no longer carries the Latest label.

## 中文

本文档仅面向仓库管理员。

仅安装与使用请看仓库根目录的 [README.md](../README.md)；开发相关参见 [架构文档](./architecture.md)、[模块文档](./modules.md)。

### 1. 总览

发版分两段:**本地** 用 `cargo release` 更新版本号和变更日志、创建标签并推送；**CI** 监听 `v*` tag，自动跑 lint/test、编译三个平台二进制和 Python wheel、从变更日志提取发布说明、创建 GitHub Release，并发布到 crates.io 和 PyPI。

```
本地: cargo release patch --execute
        │   更新 Cargo.toml、Cargo.lock 和 CHANGELOG.md
        │   commit "release: 0.2.1"
        │   tag v0.2.1
        └─→ git push (branch + tag)
                            │
GitHub Actions (build.yml) ←┘
  ├─ preflight        (识别 release: 提交,避免双跑)
  ├─ verify-tag       (校验标签和版本号，提取变更日志)
  ├─ lint             (fmt + clippy -D warnings + cargo test)
  ├─ build (×3)       (linux-gnu / aarch64-darwin / windows-msvc)
  ├─ wheels (×3)      (同三平台,maturin 打 Python wheel)
  ├─ release          (GitHub Release + tarball/zip + .sha256)
  ├─ publish          (cargo publish → crates.io)
  └─ publish-pypi     (OIDC → PyPI)
```

`release`、`publish` 和 `publish-pypi` 都强依赖 `lint` 和 `verify-tag`，任何一项失败都不会发布。PyPI 版本由 maturin 直接读取 `Cargo.toml`,`cargo release` 仍是唯一版本来源。

### 2. 一次性准备

#### 2.1 安装发版工具

```bash
cargo install cargo-release --version 1.1.2 --locked
cargo install git-cliff --version 2.14.2 --locked
```

请使用 Python 3.11 或更高版本，并检出包含标签的完整 Git 仓库。确认 PATH 中有 git-cliff 和 cargo-release。

#### 2.2 准备 crates.io token(仓库管理员一次性)

1. 在 <https://crates.io/settings/tokens> 创建 token，scope 勾选 `publish-update`(首次发布额外勾 `publish-new`)，crate 限定为 `ssh-channels-hub`。
2. GitHub 仓库 → **Settings → Secrets and variables → Actions → New repository secret**:
   - Name: `CARGO_REGISTRY_TOKEN`
   - Value: 上一步生成的 token

token 只在第一次配置和需要轮换时操作，日常发版无需关心。

#### 2.3 准备 PyPI Trusted Publisher(仓库管理员一次性)

PyPI 使用 Trusted Publisher(OIDC)，不需要长期 token。首次发布前:

1. 在 GitHub 仓库的 **Settings → Environments** 创建名为 `pypi` 的 environment。
2. 登录 <https://pypi.org/manage/account/publishing/>，添加 pending publisher:
   - PyPI Project Name: `ssh-channels-hub`
   - Owner: `maoXyzt`
   - Repository name: `ssh-channels-hub`
   - Workflow filename: `build.yml`
   - Environment name: `pypi`
3. 第一次发布成功后，pending publisher 会自动转为正式 publisher。

没配置或字段不一致时，只有 `publish-pypi` job 会失败；补好配置后可直接重跑该 job。

### 3. 发版前检查

#### 3.1 commit 信息要符合 conventional commits

`git-cliff` 从当前清单版本对应的标签到 HEAD 的提交里提取生成 changelog，识别以下前缀:

| 前缀 | 分组 | 是否出现在 changelog |
|---|---|---|
| `feat:` | Features | ✅ |
| `fix:` | Bug Fixes | ✅ |
| `perf:` | Performance | ✅ |
| `refactor:` | Refactor | ✅ |
| `docs:` | Documentation | ✅ |
| `chore:` | Miscellaneous | ❌ (skip) |
| `ci:` | CI/CD | ❌ (skip) |
| 其他 | — | ❌ (filter_unconventional) |

分类规则见 [cliff.toml](../cliff.toml)。未使用上述前缀的重要改动应手工补入发布说明。

#### 3.2 更新 CHANGELOG.md

1. 获取完整标签，检查上次成功发布 GitHub Release 以来的提交。将示例版本替换为上次发布版本和本次目标版本。
2. 在 [CHANGELOG.md](../CHANGELOG.md) 的 `## [Unreleased]` 下补充升级步骤、不兼容变更和使用示例。小节使用 `###`，版本号和日期由发版钩子填写。发版前提交并合并这些说明。重试发版时，检查上次成功发布以来是否有需要补充的中间版本变更。
3. 预览合并后的发布说明，对照提交清单查漏补缺，避免重复自动生成的条目。内容为空时发版会中止。

```sh
git fetch --tags
git log --oneline v0.9.1..HEAD
python3 scripts/changelog.py preview 0.10.0
```

[发版钩子](../scripts/changelog.py) 调用 git-cliff 汇总当前清单版本标签到 HEAD 的提交，忽略中间标签，将分类列表追加到手写说明之后。只有正式执行时才会写入带日期的新版本小节并清空 Unreleased。CI 核对最新小节与标签版本，原样提取该小节作为 GitHub Release 正文。校验失败时三个发布任务都会被阻止。

#### 3.3 本地确认 lint/test 全绿

CI 上的 `lint` job 是发版强依赖，本地先跑一遍能省一轮 CI 时间:

```bash
python3 -B -m unittest discover -s scripts
cargo fmt --all -- --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
```

#### 3.4 干跑一次 dry-run publish(可选)

```bash
cargo publish --dry-run --locked --registry crates-io
```

CI 会在 PR 和手动触发时执行这项检查。普通分支 push 会跳过；release tag push 会执行实际发布。

PR 的 macOS 和 Windows 构建任务同时验证对应平台的 wheel，每个平台只排队一次。Linux 的 manylinux wheel 单独构建。标签和手动触发仍使用三个独立的 wheel 任务并上传产物，发布时可单独重试失败的 wheel。

### 4. 发版流程

#### 4.1 切换到发版分支

先将本次发版所需的 PR 合并到 `main`，再同步本地分支并检查自上次发版以来的提交。将下方 `v0.8.0` 替换为上次成功发布的标签。

```bash
git switch main
git pull --ff-only --prune
git status --short --branch
git log --oneline v0.8.0..HEAD
```

打标签前，确认工作区干净、`main` 与 `origin/main` 一致，且日志包含每个预期的合并或 squash 提交。

#### 4.2 干跑确认

不带 `--execute` 是 dry-run，会打印将要执行的所有动作但不真改:

```bash
cargo release patch          # 0.2.0 → 0.2.1
cargo release minor          # 0.2.0 → 0.3.0
cargo release 1.0.0          # 指定版本
```

确认预览列出以下计划动作（不会实际执行）:

- 核对合并后的发布说明和目标版本，确认将更新 `CHANGELOG.md`、`Cargo.toml` 和 `Cargo.lock`
- commit message: `release: <new-version>`
- tag: `v<new-version>`
- push to `origin`

#### 4.3 真正执行

在第 4.2 节已预览的命令末尾加上 `--execute`。重试时先预览明确指定的未占用版本。例如，若 `v0.2.1` 失败，可先运行 `cargo release 0.2.2`。将下方 `0.2.2` 替换为刚才预览的版本。

```bash
cargo release 0.2.2 --execute
```

执行后 `cargo-release` 会自动:

1. 更新 `Cargo.toml`、`Cargo.lock` 和 `CHANGELOG.md`
2. `git commit -m "release: <new-version>"`
3. `git tag -a v<new-version> -m "release <new-version>"`
4. `git push` + `git push --tags`

#### 4.4 等 CI 跑完

1. <https://github.com/maoXyzt/ssh-channels-hub/actions> 观察 `build` workflow
2. `build` 和 `wheels` 在 `lint` 后并行运行。GitHub Release 依赖构建和变更日志，crates.io 依赖构建，PyPI 依赖 wheel。三个发布任务各自执行，请分别确认。
3. 全绿后:
   - GitHub Releases 出现 `v<new-version>`，挂着 3 份压缩包 + `.sha256`，正文与标签中的变更日志一致
   - <https://crates.io/crates/ssh-channels-hub> 出现新版本
   - <https://pypi.org/project/ssh-channels-hub/> 出现新版本和 3 份 wheel

在对应标签的检出目录运行 `python3 scripts/changelog.py extract 0.10.0`，将版本替换为实际发布版本，逐项核对 GitHub Release 正文。

把三个归档和校验文件下载到空目录。构建任务在上传前验证 SHA-256 和 LF 换行。macOS 可运行 `shasum -a 256 -c *.sha256`，Linux 可运行 `sha256sum -c *.sha256`。在 macOS 上核验 v0.10.0 的 Windows 校验文件时，先去掉回车字符，运行 `tr -d '\r' < ssh-channels-hub-x86_64-pc-windows-msvc.zip.sha256 | shasum -a 256 -c -`。

### 5. 防呆机制

发布前请核对以下检查项。

| 风险 | 防御 |
|---|---|
| `Cargo.toml` 版本和 tag 不一致 | `cargo release` 同一动作产出两者；CI `publish` / `publish-pypi` 都依赖 `verify-tag` 再校验 tag↔manifest |
| `cargo release` 意外发布 | `[package.metadata.release].publish = false` 禁用其本地发布步骤；`[package].publish` 保持未设置，因此 CI 仍可运行 `cargo publish` |
| 平台编译挂掉但已发包 | `publish` 依赖 `build` 全绿；`publish-pypi` 依赖 `wheels` 全绿 |
| 代码有 fmt / clippy / 测试问题 | `lint` job 是 `release` / `publish` 的强依赖，失败则停发 |
| PR 引入 metadata 回归(license / readme / include) | PR 和手动触发会执行 `publish-dry-run`；release tag 会执行 `publish` |
| cargo-release 推 main + tag 触发双跑 CI | `preflight` job 识别 `release:` commit message，跳过 main 分支那一次重复构建 |
| PyPI token 泄漏 | PyPI 走 OIDC Trusted Publisher，没有长期 token |

### 6. 故障排查

#### CI `publish` job 报 `crate version is already uploaded`

crates.io 上的同版本不能覆盖。先核对 GitHub 和 PyPI 是否已部分发布，再决定新版本号。

#### CI `verify-tag` job 失败

检查标签所指提交的版本号。将示例版本替换为出错的标签。先核对 GitHub Release、crates.io 和 PyPI 的实际发布状态。保留已发布的标签。若任一产物已发布，按第 4 节使用新版本号。若尚无产物发布，保留错误标签，选择更高且未占用的版本重试。按第 4.2 节预览，确认会创建新标签，并核对两个包仓库都未使用该版本。

```bash
git show v0.2.1:Cargo.toml | grep '^version'
git show --no-patch v0.2.1
```

#### Release notes 空了 / 缺少某个 commit

按第 3.2 节检查提交范围，将遗漏的说明补入 Unreleased 后重新预演。已发布的标签保持不变，在下一版本补充更正。

#### CI `lint` 因 clippy 新规则突然挂了

工具链 pin 在 `dtolnay/rust-toolchain@1.101.0`，clippy 规则不会无声跟着 stable 走。如果挂了，要么修代码，要么在 `Cargo.toml` 的 `[lints]` 或源码里加局部 `#[allow(...)]`。**不要** 把 `-D warnings` 改成 `-W warnings` 来绕过。

#### `publish-pypi` job 报 `invalid-publisher` / 401

检查 §2.3 的 project、owner、repository、workflow 和 environment 是否与 PyPI 后台完全一致。修正后重跑 `publish-pypi` job，无需重打 tag。

#### `publish-pypi` job 报 `File already exists`

PyPI 不允许覆盖同版本文件。必须 bump 新版本后重新发布。

### 7. 撤回已发版本

crates.io 不允许删除版本，只能 `yank`(标记为不推荐使用，新项目无法添加这个版本作依赖，已锁定的项目仍可下载):

```bash
cargo yank --version 0.2.1
# cargo yank --version 0.2.1 --undo   # 反悔
```

在 [PyPI 版本管理页](https://pypi.org/manage/project/ssh-channels-hub/releases/) 找到受影响的版本，选择 **Options → Yank**，填写原因并确认。参见 [PyPI 撤回说明](https://docs.pypi.org/project-management/yanking/)。

保留 Git 标签。[编辑 GitHub Release](https://docs.github.com/en/repositories/releasing-projects-on-github/managing-releases-in-a-repository#editing-a-release)，写明撤回原因并链接到替代版本。将替代版本设为最新版本。暂无替代版本时，将撤回版本标记为预发布。确认撤回版本已不再显示 Latest 标记。
