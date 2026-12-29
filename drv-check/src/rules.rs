//! The rule catalogue. Each rule restates one requirement of
//! `EXAMPLE-ARCH.md` in a form a parser can test, and says what the check
//! reads, what it cannot see and how to correct the code.

/// Whether a finding fails the check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    /// The code breaks the rule as written. Fails the check.
    Error,
    /// The shape usually means a breach, but needs a reader. Never fails.
    Suspect,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Rule {
    pub id: &'static str,
    pub level: Level,
    /// The invariant of `EXAMPLE-ARCH.md` the rule serves. 0 for the
    /// rules about `drv-check` itself.
    pub invariant: u8,
    /// The heading anchor in `EXAMPLE-ARCH.md` that owns the rule.
    pub section: &'static str,
    pub summary: &'static str,
    /// What the check reads to decide.
    pub detects: &'static str,
    /// What a reviewer answers from the code alone. Yes means the checker
    /// misread the code. No means a breach.
    pub question: &'static str,
    /// Reasons that sound fair and do not dismiss a finding.
    pub no_excuse: &'static str,
    pub fix: &'static str,
}

pub const INPUT_COMPUTES: Rule = Rule {
    id: "input-computes",
    level: Level::Error,
    invariant: 1,
    section: "input-construction-does-no-work",
    summary: "Inputs project; memos compute.",
    detects: "An input type derives `drv::Input`, implements `drv::ToStatic` by hand, or \
              is named `*Input` and taken by a memo. A value type that \
              another type stores as a field is data, not an input. \
              Its constructor (a function returning `Self`), a struct literal that builds \
              it or the arguments of a call such as `RunsInput::new(..)` \
              it must only select and borrow: `&inv.mics`, `&m.runs[key]`, `name.as_str()`. \
              So does a getter whose body only selects, and a nested input's \
              constructor. A closure, a branch, `?`, a macro, a function call or any \
              other method call fails, also when a `let` computes the value just before.",
    question: "Is every field of the input a plain borrow or copy of a stored field, with \
               no call, branch or arithmetic producing it, here or in a `let` above?",
    no_excuse: "Cheap work, a one-line helper and a value computed by the caller and \
                passed in are not exceptions.",
    fix: "Borrow the field in the constructor and move the computation into a memo that \
          takes the input.",
};

pub const MEMO_IMPURE: Rule = Rule {
    id: "memo-impure",
    level: Level::Error,
    invariant: 1,
    section: "queries-desired-state-not-transitions",
    summary: "A memo is a pure function of its inputs.",
    detects: "A `#[drv::memo]` function that takes `&mut`, reads the clock, touches the \
              filesystem, environment, processes, network or threads, or uses a channel or \
              a lock.",
    question: "Does the memo's result depend only on its arguments: no clock, file, \
               environment, channel, global or `&mut`?",
    no_excuse: "Logging, metrics and a value that is read only once are not exceptions.",
    fix: "Put the outside fact on a source during ingest and pass it in as an input. Time \
          is a source field.",
};

pub const PHASE_MIX: Rule = Rule {
    id: "phase-mix",
    level: Level::Error,
    invariant: 1,
    section: "the-main-loop",
    summary: "Code that writes a source asks no questions.",
    detects: "A function that writes a source, directly or by handing it to a helper \
              that does, and also calls a memo, itself or through one plain function. \
              When the helper both writes and asks, only the helper is reported. Ingest moves data from a driver into its \
              source. Execute hands a memo's answer to a driver. Only the main loop sits \
              between the phases, and it writes nothing itself.",
    question: "Is every memo answer this function uses passed in by the main loop, with \
               none asked for here or in a helper it calls?",
    no_excuse: "Validation before a write, a convenience lookup and a command handler that \
                needs to know are not exceptions.",
    fix: "Let the main loop call the memo and pass its answer in, or move the write into \
          the driver's `process` or `execute`.",
};

pub const DECIDES_OUTSIDE_MEMO: Rule = Rule {
    id: "decides-outside-memo",
    level: Level::Error,
    invariant: 1,
    section: "driver-structure",
    summary: "Ingest and execute branch on the event or the action, never on source \
              state alone.",
    detects: "An `if`, `while` or `match` in a function that writes a source, whose \
              condition reads only that source and whose body writes a source, hands \
              one on or returns. A condition that also reads the event, the action or \
              the driver's own fields is bookkeeping and passes. Using the event only \
              as the key of a lookup does not count: it says which record, not what \
              to do. So does a branch \
              inside one that reads the event, a branch that only rejects or skips, and a loop on `len` that bounds a collection.",
    question: "Does the branch condition compare against what the event or the action \
               carries, beyond using it as the key that finds a record?",
    no_excuse: "Initialisation, defaults, fill-if-absent, capacity limits and consistency \
                repairs are not exceptions: app startup arrives as an event, and limits \
                come from a memo.",
    fix: "Move the decision into the memo that produces the action, and let the action \
          carry what the driver needs. Initialisation is no exception: app startup \
          reports it as an event, and ingest writes what the event says.",
};

pub const EXECUTE_NO_INTENT: Rule = Rule {
    id: "execute-no-intent",
    level: Level::Error,
    invariant: 1,
    section: "the-execute-pattern",
    summary: "Execute writes its intent into the source before the async work starts.",
    detects: "A function in the execute role that takes `&mut` of a source and neither \
              writes it nor passes it on. A function is in the execute role when it is \
              named `execute*`, is marked `// drv: execute`, or takes a memo's output \
              type.",
    question: "Does execute write the in-flight state to a source when it hands the work \
               to the driver?",
    no_excuse: "A fast operation, an idempotent command and a driver that reports back \
                later are not exceptions.",
    fix: "Write the in-flight state first, so the next query sees it and returns no \
          action.",
};

pub const SINGLE_WRITER: Rule = Rule {
    id: "single-writer",
    level: Level::Error,
    invariant: 1,
    section: "drivers-the-syncasync-split",
    summary: "One driver owns a source. Nothing else writes it.",
    detects: "Direct writes to one source type from more than one crate, or from the \
              methods of more than one `*Driver` type within a crate. Other types and \
              functions of the owning crate count as the driver's helpers. A \
              user-decision source has no driver, so its one writer is the dispatch of \
              the crate that holds it. A type that writes a copy it holds itself, \
              through `self`, writes no one else's source.",
    question: "Is this the only crate, and the only driver type, that writes this source \
               type?",
    no_excuse: "A small fix-up, a reset on error and a write on the owner's behalf are not \
                exceptions.",
    fix: "Send the driver a command and let it update its own source, or split the \
          source so each part has one owner.",
};

pub const LAYER_DEPS: Rule = Rule {
    id: "layer-deps",
    level: Level::Error,
    invariant: 4,
    section: "platform-drivers-shared-primitives-as-a-third-tier",
    summary: "Crates depend downward: runtime, then driver, then platform, then state.",
    detects: "A workspace dependency, direct or transitive, from `state-*` to a \
              platform, driver or runtime crate, from `platform-*` to a driver or runtime \
              crate, from `driver-*` to another driver or the runtime, directly from \
              `driver-*` to `state-*`, or from any `core` crate to a `native*` crate. \
              Tiers come from directory names, so a crate of shared value types under \
              another name is open to all. Dev dependencies are ignored.",
    question: "Does the tier list allow the dependency: state, platform, driver, runtime, \
               each depending only downward, and no core crate on a native one?",
    no_excuse: "Sharing one small type, a convenience and a path through another crate are \
                not exceptions.",
    fix: "Move the shared type down a tier, or into a primitive crate when it is a value \
          type used throughout the app, or compose the two crates in the runtime.",
};

pub const DERIVES_OUTSIDE_MEMO: Rule = Rule {
    id: "derives-outside-memo",
    level: Level::Error,
    invariant: 1,
    section: "queries-desired-state-not-transitions",
    summary: "Facts are derived in memos. A source only stores, and whoever receives a \
              memo's answer, a driver or a view, takes it as it is.",
    detects: "A plain function that returns a value, takes no `&mut` and calls a memo, \
              itself or through plain functions, inside a branch condition or a closure, \
              or branches on a local the memo produced. Also a function, not itself a \
              memo, that takes a memo's output type and filters, sorts, counts, folds or \
              searches it, and a `&self` method on a source type or a plain function \
              given a source that does the same to the source, or that tests the source in a condition or a comparison. A function given one record or one field of a source is a plain helper and does not count. A memo over plain values only, such as cron arithmetic, does \
              not count. Nor does a collection fixed by the code, such as an array.",
    question: "Does the function only pass on, look up or render stored fields or a \
               memo's answer, or filter a collection fixed by the code (an array, a \
               constant), without choosing an outcome and without filtering, sorting, \
               counting or combining data that grows?",
    no_excuse: "A thin wrapper, a single caller, cheap work, ordering for display only and \
                an adapter for a transport are not exceptions. Nor is a pure function \
                that picks one of a fixed set of outcomes from a memo's answer: output \
                follows from input through memos, so the choice is a memo. Nor is an argument from the request, such as a filter or a token: what a view looks at and with which parameters is view state, stored in a source first.",
    fix: "Make it a `#[drv::memo]` over the same inputs, or a field of the answer the \
          memo already gives, and pick its cache by how it is called: `single` for one \
          key, `lru = N` when it is asked per user or per item. A view that needs part of a collection that grows says \
          which part as view state on a source. A memo turns that into the wanted \
          query, and the driver that owns the data runs it.",
};

pub const FIXED_SLEEP: Rule = Rule {
    id: "fixed-sleep",
    level: Level::Error,
    invariant: 3,
    section: "wake-on-event-dont-spin",
    summary: "Wake on an event or a deadline, never after a fixed interval.",
    detects: "A `sleep`, `interval`, `timeout`, `recv_timeout`, `park_timeout` or \
              `wait_timeout` call given a literal `Duration`.",
    question: "Does the wait end on an event or on a deadline taken from a source, not \
               after a literal duration?",
    no_excuse: "A fallback when notification fails, a bounded retry, a short duration and \
                teardown are not exceptions. One that must stay carries `// drv: \
                allow(fixed-sleep)` and its reason.",
    fix: "Put the deadline on a source, fold it into the nearest-deadline memo and block \
          until then.",
};

pub const MARKER: Rule = Rule {
    id: "marker",
    level: Level::Error,
    invariant: 0,
    section: "",
    summary: "A `// drv:` marker must be valid, attached and needed.",
    detects: "An unknown marker, a role marker that is not directly above an item, an \
              `allow` without a known rule and a reason, or an `allow` that suppresses \
              nothing.",
    question: "Is the marker well-formed, attached to an item and still needed?",
    no_excuse: "",
    fix: "Correct or remove the marker.",
};

pub const PARSE: Rule = Rule {
    id: "parse",
    level: Level::Error,
    invariant: 0,
    section: "",
    summary: "Every checked file must parse as Rust.",
    detects: "A `.rs` file or `Cargo.toml` that does not parse.",
    question: "Does the file parse as Rust?",
    no_excuse: "",
    fix: "Fix the syntax, or exclude the path in `drv-check.toml`.",
};

pub static RULES: &[&Rule] = &[
    &INPUT_COMPUTES,
    &MEMO_IMPURE,
    &PHASE_MIX,
    &DECIDES_OUTSIDE_MEMO,
    &DERIVES_OUTSIDE_MEMO,
    &EXECUTE_NO_INTENT,
    &SINGLE_WRITER,
    &LAYER_DEPS,
    &FIXED_SLEEP,
    &MARKER,
    &PARSE,
];

pub fn rule(id: &str) -> Option<&'static Rule> {
    RULES.iter().copied().find(|rule| rule.id == id)
}
