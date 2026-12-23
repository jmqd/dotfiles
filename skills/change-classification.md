# Change Classification

How to say what kind of change a pull request or commit is, and how much it matters. The `changeclass` magic word applies this file.

A classification has two parts:

- **Class**: the kind of change. A change has one primary class.
- **Rank**: High, Medium or Low, from four factors.

## Classes

A class belongs to one of five groups. The groups are in order: a change takes its class from the first group that applies.

1. **Function**: what the system does. A user or operator gets a different result from valid use.
2. **Quality**: how well the system does it. Valid use gives the same results, at a different cost or with a different answer to bad input and failures.
3. **Structure**: how the code is arranged. The product's code changes, and nobody can observe a difference.
4. **Text**: what people read. Only comments, documents or strings change.
5. **Support**: what surrounds the code. Only tests, the build or dependencies change.

| Group | Class | Verb | The change | Also written as |
|---|---|---|---|---|
| Function | `feature` | Add | adds a capability | Let, Show |
| Function | `removal` | Drop | removes or deprecates a capability | Remove |
| Function | `bugfix` | Fix | makes behavior match its intent | Correct, Restore |
| Function | `switch` | Enable, Disable | turns existing behavior on or off | |
| Function | `tuning` | Tweak | changes the value of a setting, limit or default | Tune, Set, Default |
| Quality | `perf` | Optimize | lowers the time, memory or other cost of the same results | Speed up |
| Quality | `hardening` | Harden | gives bad input or a failure a defined, safe result | Refuse, Reject, Require, Bound |
| Structure | `refactor` | Refactor | rearranges code and keeps its behavior | Move, Rename |
| Structure | `format` | Reformat | changes only whitespace | |
| Text | `wording` | Reword | rewrites existing comments, documents or strings | Say, Name, Clarify |
| Text | `docs` | Doc | documents something that had no text | Document, Note, Describe, Record |
| Support | `test` | Test | adds or changes only tests | |
| Support | `build` | Build | changes the build, CI or developer tools | |
| Support | `deps` | Bump | changes a dependency version, pin or lock file | Upgrade, Update, Pin |

The **Verb** column is the first word of the commit subject. Ten classes take their verbs from the table in [`.gitmessage.in`](../.gitmessage.in). The other four (`hardening`, `test`, `build`, `deps`) have no verb there. Their verbs, and the verbs in the last column, come from this repository's history.

Two classes have kinds:

- `bugfix/data`: lost or corrupt data. `bugfix/security`: a hole that an attacker can use. `bugfix/crash`: a crash, a hang or a leak. `bugfix/result`: a wrong result or wrong behavior.
- `deps/security`: taken for a security fix. `deps/major`: can break callers. `deps/routine`: all other dependency changes.

### Choosing the class

- Read the diff, not the title. The verb is a hint. When the diff and the verb disagree, the diff decides, and the subject should change.
- Take the first group that applies. Tests and documents that come with a feature or a fix do not change its class. Name them as secondary classes.
- When two classes of Function or Quality apply, such as a fix and a feature, the change is two changes. Say so. If it stays one change, its primary class is the part with the higher rank.
- A revert takes the class of its effect. A revert of a broken change is a `bugfix`. A revert of a feature is a `removal`.
- Two kinds of change keep their class whatever their effect. A diff that touches only versions, pins or lock files is `deps`. A diff that changes only the words of a string that users read, such as an error message, is `wording`, and its visibility can still be High.

## Rank

Rate each factor High, Medium or Low, and give one line of evidence for each rating.

| Factor | Question | High | Medium | Low |
|---|---|---|---|---|
| Visibility | Who meets the change without looking for it? | Users or customers: UI, API or query results, CLI output, error messages, prices, published documents | Operators and other developers: configuration, logs, metrics, internal APIs, the build | Only people who read the code |
| Impact | How much changes for them when the change works? | A main workflow or most users. A release, a customer or a goal depends on it. | A secondary workflow or some users. A clear gain with limits. | An edge case or a convenience |
| Severity | How bad is the problem that it fixes or prevents? | Lost or corrupt data, a security hole, an outage, wrong results or wrong bills, with no workaround | A crash or an error that recovers, a slowdown, wrong behavior with a workaround | Cosmetic, or nothing was wrong |
| Risk | How bad is it if the change is wrong? | Wide or hard to undo: stored formats, migrations, public APIs, authentication, billing, concurrency, durability, deletion | A revert or a flag undoes it, but it is in shared code or has many callers | Local, tested, and a revert undoes it |

Take the first line that matches:

1. **High**: severity is High, or risk is High, or visibility and impact are both High.
2. **Medium**: impact is High, or two or more factors are Medium or higher.
3. **Low**: all other changes.

Severity and risk each decide alone, because one bad result is enough. Visibility never decides alone: a change that many people see but that matters little is Low. High impact that few people meet is Medium.

When you cannot choose between two levels, take the higher one and mark it with `?`. When a factor needs facts that you do not have, such as usage numbers, write `unknown`, count it as Medium, and say what would settle it.

### Examples

| Change | Class | Visibility | Impact | Severity | Risk | Rank |
|---|---|---|---|---|---|---|
| Fix a write path that corrupts stored rows in a rare case | `bugfix/data` | Low | Medium | High | Medium | High |
| Add an API endpoint that a launch depends on | `feature` | High | High | Low | Medium | High |
| Rewrite the page cache with no behavior change | `refactor` | Low | Low | Low | High | High |
| Bump a library to get a security fix | `deps/security` | Low | Medium | High | Low | High |
| Add an export button to a secondary screen | `feature` | High | Medium | Low | Low | Medium |
| Make a nightly import 10 times faster so that a large customer fits | `perf` | Medium | High | Low | Medium | Medium |
| Raise a request timeout from 5 s to 30 s | `tuning` | Medium | Medium | Low | Medium | Medium |
| Refuse oversized uploads with a clear error | `hardening` | High | Medium | Medium | Low | Medium |
| Rename a module and move its files | `refactor` | Low | Low | Low | Medium | Low |
| Fix a typo in a code comment | `wording` | Low | Low | Low | Low | Low |
| Fix a typo in a public README | `wording` | High | Low | Low | Low | Low |
| Bump a library by a patch version | `deps/routine` | Low | Low | Low | Low | Low |

## Report

For one change, report this block. Each factor has its level and its evidence on one line.

```text
Class:  bugfix/data (Function, verb Fix)
Also:   test, docs
Rank:   High (severity is High)
  Visibility  Medium  embedders that call the library API get a new error
  Impact      Medium  each database that has free pages
  Severity    High    the reported size could wrap to terabytes
  Risk        Medium  the fields of a public struct become private
```

For several changes, report one table row for each change, with the columns of the examples table and a last column for the rule line that decided the rank.
