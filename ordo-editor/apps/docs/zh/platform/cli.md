# 命令行（`ordo`）

`ordo` 命令行把规则当作文件，放在你提交到 git 的目录里。它在本地检查、测试规则，也负责和平台同步。

## 安装

```bash
npm install -g @ordo-engine/cli    # 不想安装就用：npx @ordo-engine/cli
ordo --help
```

npm 包会下载适合 Linux、macOS 或 Windows 的预编译二进制。想自己构建：`cargo install --git https://github.com/Ordo-Engine/Ordo ordo-cli`。

每个命令都支持 `--json`，输出机器可读的结果。

## 磁盘上的项目

`ordo init my-rules` 会生成：

```text
ordo.yaml              项目设置和平台关联
rulesets/<name>.json   规则集，也可以用 Ordo 规则语言写成 <name>.ordo
tests/<name>.json      规则集的测试用例
facts.json             事实目录
concepts.json          概念（基于事实的命名表达式）
contracts/<name>.json  决策契约，添加后才有
AGENTS.md              给编码 Agent 的说明
```

## 命令

| 命令 | 作用 |
| --- | --- |
| `init [dir]` | 新建项目 |
| `new ruleset\|fact\|concept <name>` | 添加规则集（带一个空测试文件）、事实或概念 |
| `validate [name]` | 编译规则集，报告错误，见[`validate` 检查什么](#validate-检查什么) |
| `test [name]` | 跑测试用例。单个文件用 `--rule` 和 `--tests` |
| `trace <name> --input <json>` | 跑一条输入，打印执行路径 |
| `impact <name>` | 列出这次改动影响的决策，见[测试与影响](/zh/guide/testing) |
| `replay <file>` | 用当前规则重跑捕获的决策 |
| `decisions <path>` | 汇总网关的决策日志，见[决策模型网关](./decision-gateway) |
| `exec --rule <file> --input <json>` | 在项目之外跑单个规则文件 |
| `eval <expr> --input <json>` | 计算一个表达式 |
| `fmt`、`lint` | 格式化规则文件；检查图结构和风格 |
| `convert <name>` | 在 JSON 和 [Ordo 规则语言](/zh/guide/ordo-language#转换)之间转换规则集 |
| `guard ...` | Agent 护栏，见 [Guard](./guard) |
| `mcp` | 作为 MCP 服务给编码 Agent 用，见 [MCP 服务](./mcp) |
| `login`、`whoami`、`link` | 登录平台，把目录关联到项目 |
| `pull`、`push`、`diff` | 和平台上的草稿同步文件 |
| `publish <name> --env <env>`、`deployments` | 发布规则集，查看部署情况 |
| `completions <shell>` | bash、zsh、fish、powershell、elvish 的补全脚本 |

`validate`、`test`、`trace`、`impact` 和 `replay` 都用内置引擎离线运行。概念的计算方式和平台一样，所以本地结果和线上一致。

## `validate` 检查什么

- 每个表达式都能解析。所有错误一次列出，并带上步骤 ID（子规则里是 `<子规则>/<步骤>`），`.ordo` 文件还会给出行号和列号。
- `next_step`、子规则和入口步骤都存在。
- 声明了[输入字段](/zh/guide/rule-structure#输入校验)时，规则只读取声明过的字段。
- 每个 `$name` 都有地方赋值：动作、决策表、调用结果或子规则输出。条件里用到没赋值的变量，运行时不报错，比较只是不成立，所以拼写错误会悄悄改变结果。`$data` 和用 `exists($name)` 判断过的名字不会报。如果你的服务传入名字以 `$` 开头的输入字段，请在 `inputSchema` 里声明。子规则只能看到传给它的绑定和自己的变量，看不到调用方的变量。
- `first` 决策表有 `default` 行，或有一行能匹配所有输入。这一项只是警告，不会让命令失败，除非规则集设置了 [`requireDefault`](/zh/guide/decision-table#要求有-default-行)。

## 和平台同步

```bash
ordo login
ordo link --org <org> --project <project>
ordo pull                                   # 规则集、目录和测试
# 修改文件
ordo push                                   # 规则集、事实、概念、测试和契约
ordo publish loan-approval --env staging
ordo deployments
ordo diff                                   # 本地文件和平台草稿的差异
```

平台保存的是 JSON。你用 `.ordo` 写的规则集会自动转换：`push` 保留平台上的画布布局，`pull` 仍然写回 `.ordo`；如果规则有变化，写回的文件不带注释。

`push` 默认全部上传，加 `--rulesets-only` 只传规则集。如果平台上有更新的修改，它会让你先 `ordo pull`。

令牌和 API 地址保存在 `~/.ordo/config.toml`（权限 600）。在 CI 里改用环境变量 `ORDO_TOKEN` 和 `ORDO_API_URL`。
