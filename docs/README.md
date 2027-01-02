# SSH Channels Hub Documentation / 文档

> English | [中文](#中文)

## English

For an overview and quick start, see the [README](../README.md) or
[Chinese README](../README-zh.md).

### User documentation

- [Create a configuration](workflow.md#init) · [Edit channels](workflow.md#editing-channels) · [Diagnostic codes](troubleshooting.md#diagnostic-codes)

- [First tunnel and example catalog](../examples/README.md) — run a local site and reach it from a server
- [Usage guide](./HowToUse.md) — TCP and Unix sockets, reverse proxies, jump hosts and monitoring
- [Configuration reference](./configuration.md): fields, examples, and errors
- [Troubleshooting](./troubleshooting.md): connection, authentication, host-key,
  and port problems
- [Connection testing](./testing.md): verify configured channels

### Design documentation

- [Architecture](./architecture.md): components and concurrency model
- [Module design](./modules.md): module responsibilities and dependencies
- [Workflows](./workflow.md): startup, connection, reconnection, and shutdown

### Maintainer documentation

- [Release guide](./how_to_release.md): publishing and withdrawal procedures
- [Development guidelines](../AGENTS.md): code conventions and contribution rules

Recommended order:

- Users: README -> Usage guide -> Configuration reference
- Developers: Architecture -> Module design -> Workflows
- Maintainers: Development guidelines -> Release guide

See also [config.example.toml](../config.example.toml) and
[LICENSE](../LICENSE).

## 中文

项目概览和快速开始见 [README](../README.md) / [中文 README](../README-zh.md)。

### 用户文档

- [创建配置](workflow.md#init-1) · [编辑通道](workflow.md#编辑通道) · [诊断码](troubleshooting.md#诊断码)

- [第一条隧道与示例目录](../examples/README-zh.md) — 从远端访问本机临时网站
- [使用教程](./HowToUse.md#中文) — TCP 与 Unix Socket、反向代理、跳板机和监控
- [配置参考](./configuration.md#中文)：完整字段、示例和配置错误
- [故障排查](./troubleshooting.md#中文)：连接、认证、主机密钥和端口问题
- [连接测试](./testing.md#中文)：验证配置的 channel

### 设计文档

- [架构设计](./architecture.md#中文)：整体架构和并发模型
- [模块设计](./modules.md#中文)：模块职责和依赖关系
- [工作流程](./workflow.md#中文)：启动、连接、重连和关闭流程

### 维护文档

- [发版手册](./how_to_release.md#中文)：版本发布和撤回流程
- [开发规范](../AGENTS.md)：代码约定和贡献要求

推荐阅读顺序：

- 新用户：README -> 使用教程 -> 配置参考
- 开发者：架构设计 -> 模块设计 -> 工作流程
- 维护者：开发规范 -> 发版手册

另见 [config.example.toml](../config.example.toml) 和 [LICENSE](../LICENSE)。
