# CLI (`ordo`)

The `ordo` CLI keeps rules as files in a folder you put in git. It checks and tests them locally, and syncs them with the platform.

## Install

```bash
npm install -g @ordo-engine/cli    # or run it without installing: npx @ordo-engine/cli
ordo --help
```

The package downloads a prebuilt binary for Linux, macOS or Windows. To build it yourself: `cargo install --git https://github.com/Ordo-Engine/Ordo ordo-cli`.

Every command takes `--json` for machine-readable output.

## A project on disk

`ordo init my-rules` creates:

```text
ordo.yaml              project settings and platform link
rulesets/<name>.json   rulesets, as JSON or in the Ordo rule language (<name>.ordo)
tests/<name>.json      test cases for a ruleset
facts.json             fact catalog
concepts.json          concepts (named expressions over facts)
contracts/<name>.json  decision contracts, when you add them
AGENTS.md              notes for coding agents
```

## Commands

| Command | What it does |
| --- | --- |
| `init [dir]` | Create a project |
| `new ruleset\|fact\|concept <name>` | Add a ruleset (with an empty test file), a fact or a concept |
| `validate [name]` | Compile rulesets and report errors. See [What `validate` checks](#what-validate-checks) |
| `test [name]` | Run test cases. `--rule` and `--tests` for a single file |
| `trace <name> --input <json>` | Run one input and print the path |
| `impact <name>` | List the decisions an edit changed. See [Testing and Impact](/en/guide/testing) |
| `replay <file>` | Rerun captured decisions on the current rules |
| `decisions <path>` | Summarize a gateway decision log. See [Decision Model Gateway](./decision-gateway) |
| `exec --rule <file> --input <json>` | Run a single rule file outside a project |
| `eval <expr> --input <json>` | Evaluate one expression |
| `fmt`, `lint` | Format rule files; check the graph and style |
| `convert <name>` | Convert a ruleset between JSON and the [Ordo rule language](/en/guide/ordo-language#convert) |
| `guard ...` | Agent guardrails. See [Guard](./guard) |
| `mcp` | Run as an MCP server for coding agents. See [MCP Server](./mcp) |
| `login`, `whoami`, `link` | Sign in to the platform and link the folder to a project |
| `pull`, `push`, `diff` | Sync files with the platform's drafts |
| `publish <name> --env <env>`, `deployments` | Release a ruleset and watch its deployments |
| `completions <shell>` | Shell completion for bash, zsh, fish, powershell or elvish |

`validate`, `test`, `trace`, `impact` and `replay` run on the embedded engine, offline. Concepts are computed the same way the platform does it, so local results match production.

## What `validate` checks

- Every expression parses. All errors are listed, each with its step id (`<sub-rule>/<step>` inside a sub-rule), and with the line and column in `.ordo` files.
- Every `next_step`, sub-rule and entry step exists.
- With an [input schema](/en/guide/rule-structure#input-schema), rules only read declared fields.
- Every `$name` is set somewhere: by an action, a decision table, a call result or a sub-rule output. In a condition, an unset variable is no error at run time: the comparison is just false, so a typo quietly changes the result. `$data` and names tested with `exists($name)` are not reported. If your service sends an input field whose name starts with `$`, declare it in the input schema. A sub-rule sees its bindings and its own variables, not the caller's.
- A `first` decision table has a `default` row, or a row that matches everything. This is a warning and does not fail the command, unless the ruleset sets [`requireDefault`](/en/guide/decision-table#require-a-default-row).

## Sync with the platform

```bash
ordo login
ordo link --org <org> --project <project>
ordo pull                                   # rulesets, catalog and tests
# edit files
ordo push                                   # rulesets, facts, concepts, tests and contracts
ordo publish loan-approval --env staging
ordo deployments
ordo diff                                   # local files against the platform's drafts
```

The platform stores JSON. A ruleset you keep as `.ordo` is converted on the way: `push` keeps the canvas layout that is on the platform, and `pull` writes your file in `.ordo` again, without comments if the rules changed.

`push` sends everything unless you add `--rulesets-only`. If the platform has newer changes, it asks you to `ordo pull` first.

The token and API URL are kept in `~/.ordo/config.toml` (mode 600). In CI, set `ORDO_TOKEN` and `ORDO_API_URL` instead.
