# drv-check

Check a [`drv`](https://github.com/algesten/drv) application against the
query-driven architecture in
[EXAMPLE-ARCH.md](https://github.com/algesten/drv/blob/main/EXAMPLE-ARCH.md).

`drv-check` is an optional extra. It reads `.rs` and `Cargo.toml` files and
never takes part in compiling the application, so it adds nothing to build
times and needs no proc macros.

```sh
cargo install drv-check
drv-check                       # check the current directory
drv-check --rules               # list the rules
drv-check --explain phase-mix   # what one rule reads and how to fix a breach
```

An **error** breaks a rule as written and fails the check. Every rule is an
error today. A **suspect** is a shape that needs a reader and never fails; the
level exists for rules still being tuned. `--json` hands findings to a tool. `--brief` hands them to a reviewer, human or
model: each finding comes with one question to answer from the code, the reasons
that do not excuse it, the fix and the code. The question is about what the code
does, never about whether the rule should apply.

## Roles

Roles are inferred, so ordinary drv code needs no annotation.

| Role | Recognised as |
| --- | --- |
| memo | A function with `#[drv::memo]`. |
| input | A type that derives `drv::Input`, implements `drv::ToStatic` by hand, or is named `*Input` and taken by a memo. A value type that a source stores is data, not an input. |
| source | A type an input borrows from, in its constructor or in a struct literal that builds it, or a type a `*Driver`'s `process` or `execute` takes by `&mut`. |
| ingest, execute | A function that writes a source. It is in the execute role when it is named `execute*` or takes a memo's output type. Otherwise it ingests. |

A write is an assignment or a mutating method call on a `&mut` source
parameter, or through a struct field whose type is a source, such as
`self.model.runs.insert(..)`. A local bound to part of a source, as in
`let run = model.runs.get_mut(id)?`, is followed too.

## Markers

Three comments adjust the result where inference falls short. They cost
nothing to compile.

```rust
// drv: source
pub struct Clock { pub now: Instant }

// drv: execute
fn open(&self, cap: &mut MicCapture) { /* … */ }

// drv: allow(decides-outside-memo) the worker reports no id on close
if cap.device_id.is_none() { return; }
```

`// drv: ingest` is the fourth role marker. An `allow` covers the item it
sits above, or the one line it sits on or above, and must give a reason. An
`allow` that suppresses nothing is an error.

## Existing code

A baseline accepts the errors a codebase already has, so that only new ones
fail:

```sh
drv-check --write-baseline drv-check.baseline
drv-check --baseline drv-check.baseline
```

The baseline counts errors per rule and function without line numbers, so it
survives unrelated edits.

## Settings

An optional `drv-check.toml` in the checked directory:

```toml
exclude = ["prototype"]    # paths to leave unchecked
sources = ["Model"]        # more source types
impure = ["reqwest::"]     # more calls a memo must not make
```

## Limits

The checks read syntax, not types.

- Types are matched by name. An alias or a generic `&mut T` hides a source.
- A call resolves only to a function name that is defined once in the
  workspace or once in the calling file. Method calls are not resolved.
- A writer can call a pure helper that decides from plain values. Nothing
  flags that.
- Code inside a macro is checked only when its arguments are expressions.
- Tests, benches, examples and build scripts are not checked.

Whether a memo computes the right thing, and whether a driver's state covers
every case, stay with a reviewer.
