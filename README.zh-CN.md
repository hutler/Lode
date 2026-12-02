# Lode

[English](README.md)

<p align="center">
  <img src="docs/logo/lode-banner-v2.png" alt="Lode 标志旁，一名像素风格的红发矿工举着青绿色水晶" width="592">
</p>

Lode 是一套可自行部署的集中式版本控制系统，适合需要在同一仓库中管理源代码和大型二进制资产的团队。修订历史、文件锁和待评审的变更都保存在同一台服务器上。

开发者可以使用命令行客户端 `lode`，美术人员可以使用桌面客户端 Lode Desk 或在虚幻编辑器中工作。AI 智能体可以通过命令行或模型上下文协议（MCP）访问项目。

## 快速开始

从 [GitHub Releases](https://github.com/hutler/Lode/releases) 下载并安装适用于你操作系统的命令行客户端。如果团队已经搭建了服务器并创建了仓库（depot），可以按下面的示例登录并检出工作区。请将示例中的服务器地址和仓库名换成团队使用的值。

```sh
lode login https://lode.example.com
lode checkout https://lode.example.com/game game
cd game
lode status --remote
```

示例中的 `/game` 是服务器上的仓库路径，第二个 `game` 是要创建的本地目录。`lode status --remote` 会列出本地变更，并查询哪些文件有新版本、哪些文件已被锁定。

如果要搭建服务器，请参阅 [Linux 部署指南](lode/docs/deploy-linux-for-agents.md)或[安装与使用手册](lode/docs/user-guide.html)。如果要迁入已有项目，可用 `lode init` 把本地目录中的文件纳入版本控制。要保留 Git 或 SVN 的提交历史，请使用相应的[导入命令](lode/docs/CLI-JSON.md)。

## 团队工作流程

- **管理大型资产。** 用工作区视图（view）选择需要检出的路径。服务器会对相同内容去重。修改大文件后，只需传输有变化的数据块。团队还可以要求成员在编辑指定资产前先取得独占锁。
- **评审变更。** 用变更列表（changelist）把相关修改归为一组，再搁置到服务器上供同事评审。每组搁置变更（shelf）都有版本号，提交时需指明已评审的版本。仓库策略可以要求该版本先通过持续集成（CI）检查和内容校验。
- **合并分支。** 每次提交都是原子操作。同一仓库内的修订号跨分支统一分配，合并时会记录来源。团队可以通过流（stream）规定变更应沿哪些方向在分支之间合并。
- **编写自动化工具。** 命令行支持以 JSON 格式返回结果。本地 MCP 服务可以直接操作工作区。远程 MCP 服务无需检出文件即可读取仓库并创建搁置变更。每个智能体都有自己的身份和授权范围，修订历史会记录变更的作者。

## 文档

以下文档为英文版。

| 任务 | 文档 |
| --- | --- |
| 日常操作 | [用户手册（HTML）](lode/docs/user-guide.html) · [PDF 版](lode/docs/Lode-User-Guide.pdf) |
| 使用智能体操作仓库 | [智能体指南与任务索引](docs/agent-guide.md) · [MCP 工具](lode/docs/MCP.md) · [命令行 JSON 接口](lode/docs/CLI-JSON.md) |
| 编写提交前检查 | [本地与服务器端校验](docs/agent-validation.md) · [可运行的 Python 示例](lode/examples/validate/) |
| 服务器运维与 CI 集成 | [运维指南](docs/agent-operations.md) · [升级与备份](lode/docs/UPGRADING.md) |
| 桌面客户端与编辑器 | [Desk 指南](desk/docs/guide.md) · [Unreal 指南](unreal/docs/guide.md) |
| 构建与贡献 | [客户端开发与发布](docs/agent-clients.md) · [仓库规则](AGENTS.md) · [系统架构](lode/docs/ARCHITECTURE.md) |

## 从源码构建

构建 [Lode 核心组件](lode/)需要 Rust 1.88 或更高版本。Windows 用户还需安装 MSVC C++ 构建工具。在项目根目录执行以下命令即可构建并运行测试。

```sh
cd lode
cargo build --workspace
cargo test --workspace
```

[Lode Desk](desk/) 使用独立的 Rust 工作区，需要 Rust 1.92 或更高版本。它依赖固定版本的核心组件，有自己的 CI 流程和发布标签。

[虚幻编辑器插件](unreal/)调用本机已安装的 `lode` 命令并读取其 JSON 输出。已发布的安装包可在 [GitHub Releases](https://github.com/hutler/Lode/releases) 下载，功能开发进度见[任务索引](lode/docs/tasks/README.md)。

Lode 采用 [Apache 2.0 许可证](LICENSE)。
