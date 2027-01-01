# SSH Channels Hub Release Guide / 发版手册

> English | [中文](#中文)

## English

This guide is for repository maintainers. For installation and usage, see the
[README](../README.md). For development details, see
[Architecture](./architecture.md) and [Module design](./modules.md).

### 1. Overview

Releases have two stages: local `cargo release` updates the version, creates the
commit and tag, and pushes them; CI reacts to the `v*` tag, verifies and builds
the project, creates the GitHub Release, and publishes to crates.io and PyPI.

```text
Local: cargo release patch --execute
  |- update Cargo.toml and Cargo.lock
  |- commit "release: 0.2.1"
  |- tag v0.2.1
  `- push branch and tag
             |
GitHub Actions build.yml
  |- preflight
  |- verify-tag
  |- lint (fmt, clippy, tests)
  |- changelog (git-cliff)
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

#### 2.1 Install `cargo-release`

```bash
cargo install cargo-release --version 1.1.2 --locked
```

Update the pinned version only after verifying its dry-run against this workflow.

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

`git-cliff` builds release notes from commits since the previous tag:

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

See [cliff.toml](../cliff.toml). Fix incorrect commit prefixes before release
with amend or rebase; otherwise they will not appear in release notes.

#### 3.2 Run lint and tests locally

```bash
cargo fmt --all -- --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
```

#### 3.3 Optional publish dry run

```bash
cargo publish --dry-run --locked --registry crates-io
```

CI runs this check for pull requests and manual dispatches. Ordinary branch
pushes skip it; release tag pushes run the actual publish job.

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

Confirm that the preview reports it would update both Cargo files, create
`release: <new-version>`, tag `v<new-version>`, and push to `origin`.

#### 4.3 Execute

Run the command you previewed in 4.2 with `--execute` added. For a retry, preview the exact unused version first (for example, `cargo release 0.2.2` if `v0.2.1` failed). Replace `0.2.2` below with that same version.

```bash
cargo release 0.2.2 --execute
```

This updates `Cargo.toml` and `Cargo.lock`, commits, creates an annotated tag,
and pushes the branch and tags.

#### 4.4 Monitor CI

Watch the [build workflow](https://github.com/maoXyzt/ssh-channels-hub/actions).
The publishing jobs run independently once their dependencies pass. Confirm the GitHub Release archives and checksums, the new
[crates.io version](https://crates.io/crates/ssh-channels-hub), and the new
[PyPI version](https://pypi.org/project/ssh-channels-hub/).

For every GitHub Release, compare its notes with the full commit range. For example, run `git log --oneline v0.2.0..v0.2.2` with the previous published GitHub Release tag and the new release tag. An intervening tag can truncate `git-cliff --latest` even if only crates.io or PyPI published that version, or nothing shipped. Include changes from those tags when editing the GitHub Release to fill any gaps.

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
Correct history before release; after release, document the omission in the next
version rather than rewriting published history.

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

发版分两段:**本地** 用 `cargo release` 同时 bump 版本号 + 打 tag + 推送；**CI** 监听 `v*` tag，自动跑 lint/test、编译三个平台二进制和 Python wheel、生成 changelog、创建 GitHub Release，并发布到 crates.io 和 PyPI。

```
本地: cargo release patch --execute
        │   bump Cargo.toml + Cargo.lock
        │   commit "release: 0.2.1"
        │   tag v0.2.1
        └─→ git push (branch + tag)
                            │
GitHub Actions (build.yml) ←┘
  ├─ preflight        (识别 release: 提交,避免双跑)
  ├─ verify-tag       (tag ↔ Cargo.toml version 校验)
  ├─ lint             (fmt + clippy -D warnings + cargo test)
  ├─ changelog        (git-cliff 从 conventional commits 生成 release notes)
  ├─ build (×3)       (linux-gnu / aarch64-darwin / windows-msvc)
  ├─ wheels (×3)      (同三平台,maturin 打 Python wheel)
  ├─ release          (GitHub Release + tarball/zip + .sha256)
  ├─ publish          (cargo publish → crates.io)
  └─ publish-pypi     (OIDC → PyPI)
```

`release`、`publish` 和 `publish-pypi` 都强依赖 `lint` 和 `verify-tag`，任何一项失败都不会发布。PyPI 版本由 maturin 直接读取 `Cargo.toml`,`cargo release` 仍是唯一版本来源。

### 2. 一次性准备

#### 2.1 安装 cargo-release

```bash
cargo install cargo-release --version 1.1.2 --locked
```

只有用 dry-run 验证新版本与本流程一致后，才更新固定版本。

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

`git-cliff` 从最近一个 tag 到 HEAD 的提交里提取生成 changelog，识别以下前缀:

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

具体规则在 [cliff.toml](../cliff.toml) 里。如果发现 commit 没用正确前缀，在发版前用 `git commit --amend` 或 rebase 修正，否则不会出现在 release notes 里。

#### 3.2 本地确认 lint/test 全绿

CI 上的 `lint` job 是发版强依赖，本地先跑一遍能省一轮 CI 时间:

```bash
cargo fmt --all -- --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
```

#### 3.3 干跑一次 dry-run publish(可选)

```bash
cargo publish --dry-run --locked --registry crates-io
```

CI 会在 PR 和手动触发时执行这项检查。普通分支 push 会跳过；release tag push 会执行实际发布。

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

- `Cargo.toml` 与 `Cargo.lock` 的 `version` 改写
- commit message: `release: <new-version>`
- tag: `v<new-version>`
- push to `origin`

#### 4.3 真正执行

在第 4.2 节已预览的命令末尾加上 `--execute`。重试时先预览明确指定的未占用版本。例如，若 `v0.2.1` 失败，可先运行 `cargo release 0.2.2`。将下方 `0.2.2` 替换为刚才预览的版本。

```bash
cargo release 0.2.2 --execute
```

执行后 `cargo-release` 会自动:

1. 改写 `Cargo.toml` + `Cargo.lock` 的 `version`
2. `git commit -m "release: <new-version>"`
3. `git tag -a v<new-version> -m "release <new-version>"`
4. `git push` + `git push --tags`

#### 4.4 等 CI 跑完

1. <https://github.com/maoXyzt/ssh-channels-hub/actions> 观察 `build` workflow
2. `build` 和 `wheels` 在 `lint` 后并行运行。GitHub Release 依赖构建和变更日志，crates.io 依赖构建，PyPI 依赖 wheel。三个发布任务各自执行，请分别确认。
3. 全绿后:
   - GitHub Releases 出现 `v<new-version>`，挂着 3 份压缩包 + `.sha256`，body 是 git-cliff 渲染的 changelog
   - <https://crates.io/crates/ssh-channels-hub> 出现新版本
   - <https://pypi.org/project/ssh-channels-hub/> 出现新版本和 3 份 wheel

每次发布 GitHub Release 都要对照完整提交范围核对说明。例如，运行 `git log --oneline v0.2.0..v0.2.2`，将两个标签分别替换为上一个已发布的 GitHub Release 标签和本次发布的标签。即使中间版本只发布到了 crates.io 或 PyPI，或完全没有发布，中间标签也可能让 `git-cliff --latest` 漏掉较早的提交。编辑 GitHub Release 说明，补齐遗漏的变更，包括这些中间版本的变更。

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

git-cliff 只识别 conventional commits 前缀(见 §3.1)。检查那段时间的 `git log --oneline v<prev>..HEAD`，把不符合前缀的 commit 找出来。已经推上去的 commit 改前缀代价大，通常的处理是在下一个版本的 release notes 里手动补一句说明，或者用 `git commit --allow-empty -m "fix: <说明>"` 补一条空 commit。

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
