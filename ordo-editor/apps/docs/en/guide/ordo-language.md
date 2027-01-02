# Ordo Rule Language

The Ordo rule language is the form of a ruleset that people write and read. It says the same as the [JSON form](./rule-structure), with less punctuation, and it can hold comments. Files end in `.ordo`.

```ordo
# Agreed with the risk team in June.
ruleset "loan-approval" {
  version = "1.0.0"
  start   = check

  input {
    age    : number
    income : decimal
  }
}

decision check "Basic checks" {
  when age < 18       -> reject "Under 18"
  when income < 30000 -> reject
  else                -> approve
}

result approve "Approved" {
  code    = "APPROVED"
  message = "Application approved"
  output { limit = income * 0.3 }
}

result reject "Rejected" {
  code = "REJECTED"
}
```

Save it as `rulesets/loan-approval.ordo` in a [project](/en/platform/cli). Every `ordo` command reads it, and `ordo-server` loads it from `--rules-dir`. The HTTP and gRPC APIs, the SDKs, the platform and Studio use JSON. [`ordo convert`](#convert) goes from one to the other.

A ruleset has one file. If both `loan-approval.json` and `loan-approval.ordo` exist, the commands stop and say so.

## Basics

- `#` starts a comment that ends with the line.
- Each statement stands on its own line. An expression may go on over several lines if a line ends, or the next one starts, with an operator, and inside brackets.
- `->` names the step that comes next.
- A name is a word of letters, digits, `_` and `-`. Any other name is written in quotes: `"step 1"`.
- A text stands in double quotes. `\"`, `\\`, `\n` and `\t` are the usual escapes.
- Conditions and values are [expressions](./expression-syntax). `applicant.age` reads an input field, `$dti` reads a variable. Where a variable is set, its name has no `$`.
- Blocks can come in any order.

`ordo fmt` lines up the columns and keeps your comments and line breaks. Two blocks with the same step name, a step that does not exist and an unknown word are errors, each with its line and column:

```text
rulesets/loan-approval.ordo:13:23: expected `->` and the next step after the condition, found `reject`
  13 |   when age < 18       reject "Under 18"
     |                       ^
```

## `ruleset`

Every file has one `ruleset` block with the name callers use.

```ordo
ruleset "loan-check" {
  description     = "Checks a loan application"
  version         = "2.1.0"
  tags            = ["loan", "risk"]
  timeout_ms      = 250
  trace           = true
  require_default = true
  start           = hard_rules

  metadata {
    owner       = "risk team"
    "cost code" = "A-17"
  }
}
```

| Setting           | JSON                    | Meaning                                   |
| ----------------- | ----------------------- | ----------------------------------------- |
| `start`           | `startStepId`           | The first step. Required.                 |
| `version`         | `version`               | Version text, `1.0.0` if left out         |
| `description`     | `description`           | Text for people                           |
| `tags`            | `tags`                  | A list of texts                           |
| `timeout_ms`      | `timeout`               | Execution timeout in milliseconds         |
| `trace`           | `enableTrace`           | Record a trace of every run               |
| `require_default` | `requireDefault`        | [Require a default row](./decision-table#require-a-default-row) in tables |
| `metadata { }`    | `metadata`              | Your own names and texts                  |
| `input { }`       | `inputSchema`           | The fields the caller sends, see below    |
| `output { }`      | `outputSchema`          | The fields of the result, for documentation |

### `input`

Declares the input. Input that does not match is rejected before any rule runs, see [Input schema](./rule-structure#input-schema).

```ordo
ruleset "loan-check" {
  start = hard_rules

  input {
    applicant "Who applies" {
      age      : number
      income   : decimal          "Per month, before tax"
      tier     : string  = "none" "none, silver or gold"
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

- `name : type` is a required field. The types are `string`, `number`, `decimal` (exact, for money), `boolean`, `array`, `object` and `any`.
- `type?` may be missing or `null`.
- `= value` is used when the field is missing. Such a field is optional. To mark it as required all the same, write `string required = "none"`.
- `name { … }` is a required object with fields. An optional one is `name : object? { … }`.
- `array of type` checks each item. `array of string?` also accepts `null` items.
- The text at the end, or before the `{`, is a description.

`output { }` uses the same form.

## Steps

A step starts with its kind and its name. The text after the name is the title that traces and Studio show. Every step can have a `description = "…"`.

### `decision`

Takes the first branch whose condition is true, or else the `else` branch.

```ordo
decision hard_rules "Hard rules" {
  description = "Stops what we never accept"
  when applicant.age < 18    -> reject "Under 18"
  when applicant.income <= 0 -> reject
  when applicant.tier == "none"
    && applicant.income < 100 -> manual
  else                       -> grade
}
```

The text after the target is the label of the branch in Studio. Without an `else`, a run that matches no branch fails.

### `action`

Sets variables, calls services and logs, in this order.

```ordo
action score "Score" {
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
  log info "score done"
  -> risk
}
```

- `name = expression` sets the variable that later steps and lines read as `$name`. `description` is the step's own text. To set a variable with that name, write `"description" = …`.
- `call "service" "operation"` is an [external call](./rule-structure#external-calls). Write `name = call …` to keep the result. The block with `timeout_ms` and `params` is optional.
- `log "text"` writes a log line, `log debug`, `log info`, `log warn` or `log error` sets the level. An action logs once.

The engine sets all variables of an action before it makes the calls, so the file has to say it in that order. To use the result of a call, add another `action`.

### `table`

A [decision table](./decision-table). The first row names the input columns, which are expressions, and after `=>` the variables to set.

```ordo
table grade "Grade" {
  hit = first

  | applicant.tier       | applicant.age | $dti               => grade | reason                          |
  | "gold"               | 18..65        | <= 0.30            => "A"   | ""                              |
  | ["silver", "bronze"] | -             | <= 0.40            => "B"   | concat("tier ", applicant.tier) |
  | not in ["none"]      | -             | when $dti < $limit => "C"   | null                            |
  | else                                                      => "D"   | "no row"                        |

  -> route
}
```

| Input cell                     | Matches when                                        |
| ------------------------------ | --------------------------------------------------- |
| `-`                            | always                                              |
| `"gold"`, `42`, `true`         | the input equals the value                          |
| `["silver", "bronze"]`         | the input is one of the values                      |
| `>= 1000`, `!= "x"`, `== $max` | the comparison holds                                |
| `18..65`                       | the number is in the range, ends included           |
| `in $list`, `not in ["a"]`     | the input is, or is not, in the list                |
| `when <condition>`             | the condition is true, it can use any field         |

An output cell is a value or an expression. There is no `=` in front of it as in JSON, because a text always has quotes here.

`hit = first` takes the first matching row, and the `else` row if none matches. `hit = collect` takes all matching rows and makes a list of each output, or one value with `aggregate = sum`, `count`, `min` or `max`:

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

Ends the run.

```ordo
result approve "Approved" {
  code    = "APPROVED"
  message = "Application approved"
  output {
    grade = $grade
    limit = applicant.income * 0.3
  }
}
```

`code` is required. `code` and `message` are fixed texts. Put computed values in `output`.

### `run` and `sub_rule`

A `sub_rule` is a graph of steps inside the file. A `run` step runs it.

```ordo
run risk "Risk" {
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

- `input` of the `run` step sets the fields the sub-rule reads. It sees nothing else of the caller.
- `output` copies variables back: here `$score` of the sub-rule becomes `$risk`.
- `return_policy = continue` goes on with the next step, which is the default. On the platform, `return_policy = propagate_terminal` without a `->` line makes the result of the sub-rule the result of the run.
- `input { }` and `output { }` of the `sub_rule` declare its fields, for Studio.

## Convert

```bash
ordo convert loan-approval                  # print the other format
ordo convert loan-approval -o approval.json # write a new file
ordo convert loan-approval --replace        # write the new file, delete the old one
ordo convert --to ordo --replace            # every ruleset of the project
```

Without `--replace`, no file is changed or deleted, and an existing file is never overwritten. The text form is read back and compared before it is written, so the rules decide the same as before. A ruleset that has no text form, such as a draft with an unfinished condition, is refused with the reasons.

Not everything survives, and `ordo convert` says what does not:

| What | Happens to it |
| --- | --- |
| Comments | JSON has no place for them. They are lost on the way to JSON. |
| Canvas positions, step groups, the editor's time stamps | Not in `.ordo` files. `ordo push` keeps those that are on the platform. |
| Branch ids | New ones are made: `<step>-b0`, `<step>-b1`, … `ordo push` keeps the ones on the platform. |
| A branch label that only repeats its condition | Left out |
| Conditions built in Studio | Become expressions with the same meaning |
| `"*"`, `""` and `null` as input cells | Become `-` |
| A `message` or log text that is an expression | The engine shows the source of such an expression. That text is written. |
| Names, descriptions and defaults of array items | Left out, the engine does not use them |
| `call_rule_set`, `metric`, `field_missing`, `data` and other features of the [engine format](./rule-structure) that Studio does not have | The ruleset is refused. Keep it in JSON. |

### Comments and Studio

The platform and Studio store JSON, so comments stay in your file: `ordo push` tells you how many did not go along, and `ordo pull` leaves the file alone if the rules did not change.

A text view in Studio can keep comments without a change to the stored JSON model:

1. Store the `.ordo` text next to the draft, with a hash of the JSON it stands for.
2. While the hash matches the draft, show that text as it was written.
3. When the draft was changed on the canvas, write new text from it and carry the comments over. The parser keeps each comment with its statement, so a comment finds its place again by the step name, and inside the step by the branch target, the variable or the table row. Show the comments that no longer have a place instead of dropping them.

## Compiled files and signatures

[Compiled rulesets](./deployment#signed-rules) end in `.ordo` as well. They start with the bytes `ORDO`, which a text file never does, and that is how the commands and the server tell them apart. Compiled files work as before.

A text file cannot hold a signature. A server that requires signed rules refuses it like any other unsigned file. Convert it to JSON and sign that.
