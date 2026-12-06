# Leverage review: the brief

A human will read only what you flag. Do not review everything. Find the few
decisions that are hard to reverse or that turn on taste, where a minute of
their judgment now saves days later. That is leverage.

## The test

Flag a decision only when both are true:

1. **Things rest on it.** Other code, stored data, users or other systems
   depend on it, or will. Name them.
2. **The choice was open.** A capable engineer could have decided otherwise,
   or only the owner knows what was wanted. Name the alternative.

The rest is a black box. Leave out what could be fixed later inside one
function or module without a caller noticing, what a compiler, test or linter
would catch, and all style.

## Where such decisions hide

- **One-way doors:** stored formats, schemas, protocols, public interfaces,
  identifiers, config keys.
- **Dependencies:** a new library, service or tool, and what removing it
  would take.
- **Structure:** module boundaries, which way dependencies point, who owns
  state, how errors and concurrency are handled.
- **Coupling and duplication:** what must now change together; a second way
  to do one thing; two sources of truth.
- **Names:** of key abstractions, types, functions and modules, when one
  misleads or names the wrong concept. They will be said for years.
- **Shapes and signatures:** the states core data allows; many parameters or
  flags, which often hide a missing concept.
- **Doubt:** where another choice was as plausible, or the code departs from
  its surroundings, guesses at intent, or outgrows its job.

## Map the code first

Read bottom-up: plain data and functions that call nothing else here, then
each layer that builds on the one below, up to the entry points. Each layer
should tell a higher-level story. Keep to what carries the design. Where the
story breaks is a flag: a low layer that knows a high one, a cycle, one
function everything calls, one idea at two layers.

## Return

- **Story:** the layers, bottom first, one line each.
- **Calls:** `caller -> callee`, one per line.
- **Names and shapes:** what others will use (types, key functions, modules,
  config keys, commands), one line each with its fields or parameters. A
  human judges these best: list them even unflagged, and mark your doubts.
- **Queue:** the flags, most leverage first: the costliest to get wrong and
  the hardest to change later. For each, on labelled lines: **Where**
  (`path:line`, symbol), **Kind** (a heading above), **Decided**, **Rests on
  it**, **Instead**, **Ask** (the one question for the human).
- **Left closed:** the black boxes, in one line.

Five good flags beat twenty. A flag you would call minor is not one, and gets
no second list. None is a valid answer.
