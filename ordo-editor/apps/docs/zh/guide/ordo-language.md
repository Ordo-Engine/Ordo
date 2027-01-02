# Ordo 规则语言

Ordo 规则语言是给人写、给人读的规则写法。它和 [JSON 写法](./rule-structure)表达的内容一样，符号更少，还能写注释。文件以 `.ordo` 结尾。

```ordo
# 六月和风控团队确认过
ruleset "loan-approval" {
  version = "1.0.0"
  start   = check

  input {
    age    : number
    income : decimal
  }
}

decision check "基本检查" {
  when age < 18       -> reject "未成年"
  when income < 30000 -> reject
  else                -> approve
}

result approve "通过" {
  code    = "APPROVED"
  message = "申请通过"
  output { limit = income * 0.3 }
}

result reject "拒绝" {
  code = "REJECTED"
}
```

把它存成[项目](/zh/platform/cli)里的 `rulesets/loan-approval.ordo`。所有 `ordo` 命令都能读它，`ordo-server` 也会从 `--rules-dir` 加载它。HTTP 和 gRPC 接口、SDK、平台和 Studio 用的是 JSON，两种写法用 [`ordo convert`](#转换) 互转。

一个规则集只能有一个文件。`loan-approval.json` 和 `loan-approval.ordo` 同时存在时，命令会停下并报错。

## 基本写法

- `#` 开始注释，到行尾结束。
- 一条语句占一行。一行以运算符结尾，或者下一行以运算符开头，表达式就可以接着写；括号里面也可以换行。
- `->` 后面是下一个步骤。
- 名字由字母、数字、`_`、`-` 组成，中文也可以。其他名字要加引号：`"step 1"`。
- 文本写在双引号里，支持 `\"`、`\\`、`\n`、`\t` 转义。
- 条件和取值都是[表达式](./expression-syntax)。`applicant.age` 读输入字段，`$dti` 读变量。给变量赋值时，名字前面不写 `$`。
- 各个块的先后顺序随意。

`ordo fmt` 会对齐各列，保留注释和你的换行。步骤重名、步骤不存在、写错关键字都会报错，并给出行号和列号：

```text
rulesets/loan-approval.ordo:13:23: expected `->` and the next step after the condition, found `reject`
  13 |   when age < 18       reject "未成年"
     |                       ^
```

## `ruleset`

每个文件有一个 `ruleset` 块，名字就是调用时用的名字。

```ordo
ruleset "loan-check" {
  description     = "审核贷款申请"
  version         = "2.1.0"
  tags            = ["贷款", "风控"]
  timeout_ms      = 250
  trace           = true
  require_default = true
  start           = hard_rules

  metadata {
    owner       = "风控团队"
    "cost code" = "A-17"
  }
}
```

| 设置              | JSON                    | 含义                                  |
| ----------------- | ----------------------- | ------------------------------------- |
| `start`           | `startStepId`           | 第一个步骤，必填                      |
| `version`         | `version`               | 版本号，不写就是 `1.0.0`              |
| `description`     | `description`           | 给人看的说明                          |
| `tags`            | `tags`                  | 一组文本                              |
| `timeout_ms`      | `timeout`               | 执行超时，单位毫秒                    |
| `trace`           | `enableTrace`           | 每次执行都记录追踪                    |
| `require_default` | `requireDefault`        | 决策表[必须有默认行](./decision-table#要求有-default-行) |
| `metadata { }`    | `metadata`              | 自定义的名字和文本                    |
| `input { }`       | `inputSchema`           | 调用方传入的字段，见下文              |
| `output { }`      | `outputSchema`          | 结果里的字段，只作说明                |

### `input`

声明输入。不符合声明的输入会在规则执行之前被拒绝，见[输入校验](./rule-structure#输入校验)。

```ordo
ruleset "loan-check" {
  start = hard_rules

  input {
    applicant "申请人" {
      age      : number
      income   : decimal          "税前月收入"
      tier     : string  = "none" "none、silver 或 gold"
      nickname : string?
      phones   : array of string
    }
    address : object?
    lines : array? of object {
      sku : string
      qty : number = 1
    }
  }
}
```

- `名字 : 类型` 是必填字段。类型有 `string`、`number`、`decimal`（精确小数，用于金额）、`boolean`、`array`、`object` 和 `any`。
- `类型?` 表示可以不传，也可以是 `null`。
- `= 值` 是没传时用的默认值，这样的字段是可选的。如果仍要标成必填，写 `string required = "none"`。
- `名字 { … }` 是带字段的必填对象。可选的对象写成 `名字 : object? { … }`。
- `array of 类型` 会检查每个元素。`array of string?` 允许元素是 `null`。
- 行尾的文本，或者 `{` 前面的文本，是字段说明。

`output { }` 的写法相同。

## 步骤

步骤以类型和名字开头。名字后面的文本是标题，会显示在追踪和 Studio 里。每个步骤都可以写 `description = "…"`。

### `decision`

走第一个条件成立的分支，都不成立就走 `else`。

```ordo
decision hard_rules "硬性规则" {
  description = "一律不接受的情况"
  when applicant.age < 18    -> reject "未成年"
  when applicant.income <= 0 -> reject
  when applicant.tier == "none"
    && applicant.income < 100 -> manual
  else                       -> grade
}
```

目标步骤后面的文本是这个分支在 Studio 里的标签。没有 `else` 时，没有分支匹配的执行会失败。

### `action`

依次设置变量、调用服务、写日志。

```ordo
action score "评分" {
  base   = round(applicant.income / 100, 2)
  factor = if vip then 1.2 else 1
  rates = call "network.http" "GET" {
    timeout_ms = 1000
    params {
      url     = "https://example.com/rates?region=" + applicant.region
      headers = {"x-team": "risk"}
    }
  }
  call "audit.logger" "rule_executed"
  log info "评分完成"
  -> risk
}
```

- `名字 = 表达式` 设置变量，后面的行和步骤用 `$名字` 读取。`description` 是步骤自己的说明，要设置同名变量就写 `"description" = …`。
- `call "服务" "操作"` 是[外部调用](./rule-structure#外部调用)。要保留结果，写成 `名字 = call …`。带 `timeout_ms` 和 `params` 的块可以省略。
- `log "文本"` 写一行日志，`log debug`、`log info`、`log warn`、`log error` 指定级别。一个 `action` 只写一次日志。

引擎会先设置完一个 `action` 的全部变量，再发起调用，所以文件里也必须按这个顺序写。要用到调用的结果，请再加一个 `action`。

### `table`

[决策表](./decision-table)。第一行是表头：输入列是表达式，`=>` 后面是要设置的变量。

```ordo
table grade "评级" {
  hit = first

  | applicant.tier       | applicant.age | $dti               => grade | reason                          |
  | "gold"               | 18..65        | <= 0.30            => "A"   | ""                              |
  | ["silver", "bronze"] | -             | <= 0.40            => "B"   | concat("等级 ", applicant.tier) |
  | not in ["none"]      | -             | when $dti < $limit => "C"   | null                            |
  | else                                                      => "D"   | "没有匹配的行"                  |

  -> route
}
```

| 输入单元格                       | 什么时候匹配                   |
| -------------------------------- | ------------------------------ |
| `-`                              | 总是匹配                       |
| `"gold"`、`42`、`true`           | 输入等于这个值                 |
| `["silver", "bronze"]`           | 输入是其中之一                 |
| `>= 1000`、`!= "x"`、`== $max`   | 比较成立                       |
| `18..65`                         | 数字在区间内，包含两端         |
| `in $list`、`not in ["a"]`       | 在或不在列表里                 |
| `when <条件>`                    | 条件为真，可以用任何字段       |

输出单元格是一个值或一个表达式。它前面不像 JSON 那样要写 `=`，因为这里的文本总是带引号。

`hit = first` 取第一个匹配的行，没有匹配时取 `else` 行。`hit = collect` 取所有匹配的行，每个输出变成一个列表；写了 `aggregate = sum`、`count`、`min` 或 `max` 时变成一个值：

```ordo
table points {
  hit       = collect
  aggregate = sum

  | order.amount => points |
  | > 100        => 10     |
  | > 500        => 20     |

  -> decide
}
```

### `result`

结束执行。

```ordo
result approve "通过" {
  code    = "APPROVED"
  message = "申请通过"
  output {
    grade = $grade
    limit = applicant.income * 0.3
  }
}
```

`code` 必填。`code` 和 `message` 是固定文本，要计算的值放在 `output` 里。

### `run` 和 `sub_rule`

`sub_rule` 是写在同一个文件里的一组步骤，`run` 步骤负责执行它。

```ordo
run risk "风险" {
  sub_rule = risk_score
  input { age = applicant.age }
  output { risk = $score }
  -> decide
}

sub_rule risk_score {
  start = score
  input { age : number }
  output { score : number }

  action score {
    score = if age < 25 then 80 else 20
    -> done
  }

  result done {
    code = "DONE"
  }
}
```

- `run` 里的 `input` 设置子规则要读的字段，调用方的其他内容子规则都看不到。
- `output` 把变量带回来：这里子规则的 `$score` 变成 `$risk`。
- `return_policy = continue` 表示继续走下一步，这也是默认行为。在平台上，写 `return_policy = propagate_terminal` 并且不写 `->`，子规则的结果就是整次执行的结果。
- `sub_rule` 里的 `input { }` 和 `output { }` 声明它的字段，供 Studio 使用。

## 转换

```bash
ordo convert loan-approval                  # 打印另一种写法
ordo convert loan-approval -o approval.json # 写到新文件
ordo convert loan-approval --replace        # 写出新文件，删除旧文件
ordo convert --to ordo --replace            # 转换项目里的所有规则集
```

不加 `--replace` 就不会改动或删除任何文件，也从不覆盖已有的文件。写出 `.ordo` 之前会重新读一遍并和原来的规则对比，所以决策结果和之前一样。没法写成文本的规则集，比如条件还没写完的草稿，会被拒绝并说明原因。

有些内容转换后会丢，`ordo convert` 会说明丢了什么：

| 内容 | 结果 |
| --- | --- |
| 注释 | JSON 没有地方放，转成 JSON 时会丢 |
| 画布位置、步骤分组、编辑器的时间戳 | `.ordo` 文件里没有。`ordo push` 会保留平台上已有的 |
| 分支 ID | 重新生成：`<步骤>-b0`、`<步骤>-b1`……`ordo push` 会保留平台上已有的 |
| 只是重复条件的分支标签 | 省略 |
| 在 Studio 里搭的条件 | 变成含义相同的表达式 |
| 输入单元格里的 `"*"`、`""` 和 `null` | 变成 `-` |
| 写成表达式的 `message` 或日志 | 引擎显示的是这个表达式的原文，写出的就是这段文本 |
| 数组元素的名字、说明和默认值 | 省略，引擎不使用它们 |
| [引擎格式](./rule-structure)里 Studio 没有的功能，比如 `call_rule_set`、`metric`、`field_missing`、`data` | 拒绝转换，请继续用 JSON |

### 注释和 Studio

平台和 Studio 保存的是 JSON，所以注释只留在你的文件里：`ordo push` 会告诉你有几条注释没有上传；规则没有变化时，`ordo pull` 不会动你的文件。

Studio 以后的文本视图不改动 JSON 模型也能保留注释：

1. 把 `.ordo` 文本和草稿存在一起，并记下它对应的 JSON 的哈希。
2. 哈希和草稿一致时，原样显示这份文本。
3. 草稿在画布上改过之后，用新草稿生成文本，再把注释搬过去。解析器让每条注释跟着它所在的语句，所以先按步骤名，再按分支目标、变量名或表格行，就能找到原来的位置。找不到位置的注释要显示出来，不能直接丢掉。

## 编译文件和签名

[编译好的规则集](./deployment#签名规则)也以 `.ordo` 结尾。它的开头是 `ORDO` 四个字节，文本文件不会这样开头，命令行和服务器就靠这一点区分两者。编译文件的用法不变。

文本文件里放不下签名。要求签名的服务器会像拒绝其他未签名文件一样拒绝它。请先转换成 JSON，再给 JSON 签名。
