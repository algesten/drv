//! One breach and one correction per rule.

use drv_check::report::{self, Baseline};
use drv_check::{check_files, Config, Finding};

/// A mic driver and its memos, as `EXAMPLE-ARCH.md` writes them.
const SHARED: &str = r#"
pub struct MicInventory { pub permission: Permission, pub mics: Vec<Mic> }
pub struct MicCapture { pub state: CaptureState, pub device_id: Option<MicId> }

#[derive(drv::Input)]
pub struct MicsInput<'a> { pub mics: &'a Vec<Mic> }
impl<'a> MicsInput<'a> {
    pub fn new(inv: &'a MicInventory) -> Self { Self { mics: &inv.mics } }
}

#[drv::memo(single)]
fn mic_action<'a>(inv: MicsInput<'a>) -> MicAction { MicAction::Noop }

pub struct MicDriver { rx: Receiver<MicEvent>, platform: Platform }
impl MicDriver {
    pub fn process(&self, inv: &mut MicInventory) {
        while let Ok(event) = self.rx.try_recv() {
            match event {
                MicEvent::Added(mic) => inv.mics.push(mic),
                MicEvent::Removed(id) => inv.mics.retain(|m| m.id != id),
            }
        }
    }
    pub fn execute(&self, action: MicAction, cap: &mut MicCapture) {
        match action {
            MicAction::Open(id) => {
                cap.state = CaptureState::Opening;
                self.platform.open(id);
            }
            MicAction::Noop => {}
        }
    }
}
"#;

fn rules(code: &str) -> Vec<&'static str> {
    findings(code)
        .iter()
        .map(|finding| finding.rule.id)
        .collect()
}

fn findings(code: &str) -> Vec<Finding> {
    let file = (
        "crates/app/src/lib.rs".to_owned(),
        format!("{SHARED}{code}"),
    );
    check_files(&[file], &[], &Config::default())
}

#[test]
fn the_shared_driver_is_clean() {
    assert_eq!(rules(""), [""; 0]);
}

#[test]
fn an_input_constructor_only_borrows() {
    let breach = r#"
        #[derive(drv::Input)]
        pub struct CountInput { count: usize }
        impl CountInput {
            pub fn new(inv: &MicInventory) -> Self {
                Self { count: inv.mics.iter().filter(|m| m.live).count() }
            }
        }"#;
    assert_eq!(rules(breach), ["input-computes"]);
    let nested = r#"
        #[derive(drv::Input)]
        pub struct BothInput<'a> { mics: MicsInput<'a>, name: &'a str }
        impl<'a> BothInput<'a> {
            pub fn new(inv: &'a MicInventory, name: &'a String) -> Self {
                Self { mics: MicsInput::new(inv), name: name.as_str() }
            }
        }"#;
    assert_eq!(rules(nested), [""; 0]);
}

#[test]
fn an_input_literal_is_a_projection_too() {
    // The literal names `Engine` a source through the parameter it borrows from.
    let inferred = r#"
        pub struct Engine { pub runs: Vec<Run>, pub clock: u64 }
        #[derive(drv::Input)]
        pub struct RunsInput<'a> { runs: &'a Vec<Run>, now: Time }
        fn runs(engine: &Engine, now: Time) -> RunsInput<'_> {
            let all = &engine.runs;
            RunsInput { runs: all, now }
        }
        // A value passed by copy, such as `Time`, names no source.
        fn later(now: &mut Time) {
            if *now == 0 { *now = 1; }
        }
        fn tick(engine: &mut Engine) {
            if engine.clock == 0 { engine.clock = 1; }
        }"#;
    assert_eq!(rules(inferred), ["decides-outside-memo"]);

    let computed = r#"
        #[derive(drv::Input)]
        pub struct BusyInput<'a> { mics: &'a Vec<Mic>, busy: bool, live: usize }
        impl MicDriver {
            fn occupied(&self) -> bool { self.waiting > 0 }
            fn opening(&self) -> bool { self.pending.is_some() }
        }
        fn inline(inv: &MicInventory, driver: &MicDriver) -> BusyInput<'_> {
            BusyInput { mics: &inv.mics, busy: driver.occupied(), live: 0 }
        }
        // Two types declare `ready`. The field names which one is meant.
        pub struct Shell { writer: Writer }
        pub struct Writer { pending: Option<u8> }
        impl Writer { fn ready(&self) -> bool { self.pending.is_none() } }
        impl Permission { fn ready(self) -> bool { matches!(self, Self::Granted) } }
        fn held(inv: &MicInventory, shell: &Shell) -> BusyInput<'_> {
            BusyInput { mics: &inv.mics, busy: shell.writer.ready(), live: 0 }
        }
        // A getter only selects, so calling it computes nothing.
        fn getter(inv: &MicInventory, driver: &MicDriver) -> BusyInput<'_> {
            BusyInput { mics: &inv.mics, busy: driver.opening(), live: 0 }
        }
        fn before(inv: &MicInventory) -> BusyInput<'_> {
            let live = inv.mics.iter().filter(|m| m.live).count();
            BusyInput { mics: &inv.mics, busy: false, live }
        }"#;
    let found = findings(computed);
    let messages: Vec<&str> = found.iter().map(|f| f.message.as_str()).collect();
    assert_eq!(
        messages,
        [
            "input `BusyInput` is built with a computed `busy`: calls `.occupied()`",
            "input `BusyInput` is built with a computed `live`: calls `.count()`",
        ]
    );

    // A value type that a source stores is data, built during ingest.
    let stored = r#"
        pub struct Room { pub peers: Vec<Peer> }
        #[derive(drv::Input)]
        pub struct Peer { pub name: String }
        impl Peer {
            pub fn parse(text: &str) -> Self { Peer { name: text.trim().to_owned() } }
        }"#;
    assert_eq!(rules(stored), [""; 0]);

    // The arguments of a constructor call are checked like a literal's fields.
    let arguments = r#"
        fn ask(inv: &MicInventory, spare: &MicInventory) -> MicAction {
            let chosen = if inv.mics.is_empty() { spare } else { inv };
            mic_action(MicsInput::new(chosen))
        }"#;
    assert_eq!(rules(arguments), ["input-computes"]);

    // Every other type that derives `Input` is one, with or without a lifetime.
    let owned = r#"
        #[derive(drv::Input)]
        pub struct Terms { pub anonymous: bool }
        fn terms(inv: &MicInventory) -> Terms { Terms { anonymous: inv.mics.len() > 2 } }"#;
    assert_eq!(rules(owned), ["input-computes"]);
}

#[test]
fn a_memo_reads_only_its_inputs() {
    let breach = r#"
        #[drv::memo(single)]
        fn expired<'a>(inv: MicsInput<'a>) -> bool {
            let now = std::time::Instant::now();
            std::fs::read("state").is_ok() && now.elapsed().as_secs() > 1
        }
        #[drv::memo(single)]
        fn counted<'a>(inv: MicsInput<'a>, total: &mut usize) -> bool { true }"#;
    assert_eq!(rules(breach), ["memo-impure"; 3]);
}

#[test]
fn a_writer_does_not_derive() {
    // A fact worked out of the source where it is written is a decision,
    // even when no branch tests it on the spot.
    let derives = r#"
        fn ingest_mics(inv: &mut MicInventory, found: Vec<Mic>) {
            let live = inv.mics.iter().filter(|mic| mic.live).count();
            inv.live = live;
            inv.mics = found;
        }"#;
    assert_eq!(rules(derives), ["decides-outside-memo"]);

    let stores = r#"
        fn ingest_mics(inv: &mut MicInventory, found: Vec<Mic>) {
            inv.mics = found;
        }"#;
    assert_eq!(rules(stores), [""; 0]);
}

#[test]
fn a_writer_does_not_query() {
    let direct = r#"
        fn refresh(inv: &mut MicInventory) {
            inv.permission = Permission::Granted;
            let _ = mic_action(MicsInput::new(inv));
        }"#;
    assert_eq!(rules(direct), ["phase-mix"]);

    let through_a_helper = r#"
        fn plan(inv: &MicInventory) -> MicAction { mic_action(MicsInput::new(inv)) }
        fn refresh(inv: &mut MicInventory) {
            inv.mics.clear();
            plan(inv);
        }"#;
    let found = findings(through_a_helper);
    assert_eq!(found.len(), 1);
    assert_eq!(
        found[0].message,
        "`refresh` writes `MicInventory` and queries memo `mic_action` through `plan`"
    );

    // However many plain functions lie between the write and the memo.
    let far_down = r#"
        fn plan(inv: &MicInventory) -> MicAction { mic_action(MicsInput::new(inv)) }
        fn wanted(inv: &MicInventory) -> MicAction { plan(inv) }
        fn chosen(inv: &MicInventory) -> MicAction { wanted(inv) }
        fn refresh(inv: &mut MicInventory) {
            inv.mics.clear();
            chosen(inv);
        }"#;
    let found = findings(far_down);
    let mixes: Vec<_> = found.iter().filter(|f| f.rule.id == "phase-mix").collect();
    assert_eq!(mixes.len(), 1);
    assert_eq!(
        mixes[0].message,
        "`refresh` writes `MicInventory` and queries memo `mic_action` through `chosen` and \
         `wanted` and `plan`"
    );

    // The main loop passes sources along and writes nothing itself.
    let main_loop = r#"
        fn iterate(driver: &MicDriver, inv: &mut MicInventory, cap: &mut MicCapture) {
            driver.process(inv);
            let action = mic_action(MicsInput::new(inv));
            driver.execute(action, cap);
        }"#;
    assert_eq!(rules(main_loop), [""; 0]);

    // Handing the source to a helper that writes it is a write, and the
    // source is found through the declared field types.
    let hands_on = r#"
        pub struct Engine { data: Snapshot }
        pub struct Snapshot { model: MicInventory, label: Label }
        pub struct Label { model: String }
        fn clear(inv: &mut MicInventory) { inv.mics.clear(); }
        impl Engine {
            fn finish(&mut self) {
                if let MicAction::Open(_) = mic_action(MicsInput::new(&self.data.model)) {
                    clear(&mut self.data.model);
                }
            }
            fn reset(&mut self) {
                self.data.model.mics.clear();
                self.data.label.model = String::new();
                let _ = mic_action(MicsInput::new(&self.data.model));
            }
            // The breach is in `reset`, not in each of its callers.
            fn outer(&mut self) {
                self.data.model.mics.clear();
                self.reset();
            }
        }"#;
    assert_eq!(rules(hands_on), ["phase-mix", "phase-mix"]);
}

#[test]
fn ingest_and_execute_do_not_decide_from_source_state() {
    let breach = r#"
        impl MicDriver {
            pub fn process_permission(&self, inv: &mut MicInventory) {
                if inv.permission == Permission::Denied {
                    inv.mics.clear();
                }
            }
        }"#;
    assert_eq!(rules(breach), ["decides-outside-memo"]);

    // Comparing the source with the event is bookkeeping.
    let bookkeeping = r#"
        pub struct PaintState { pub in_flight: Option<FrameId> }
        pub struct PaintDriver { rx: Receiver<Ack> }
        impl PaintDriver {
            pub fn process(&self, state: &mut PaintState) {
                while let Ok(ack) = self.rx.try_recv() {
                    if state.in_flight == Some(ack.id) { state.in_flight = None; }
                }
            }
        }"#;
    assert_eq!(rules(bookkeeping), [""; 0]);

    // Inside a branch on the command, the source says how to apply it.
    let command = r#"
        fn apply(inv: &mut MicInventory, command: Command) {
            match command {
                Command::Toggle => {
                    if inv.mics.is_empty() { inv.permission = Permission::Denied; }
                }
                Command::Clear => inv.mics.clear(),
            }
        }"#;
    assert_eq!(rules(command), [""; 0]);

    // A branch that only rejects or skips changes nothing, and a loop on
    // `len` keeps a collection within bounds.
    let guards = r#"
        fn load(inv: &mut MicInventory, mic: Mic) -> Result<(), Error> {
            if inv.mics.is_empty() { return Err(Error::Empty); }
            while inv.mics.len() >= LIMIT { inv.mics.remove(0); }
            for known in &inv.mics { if known.live { continue; } }
            inv.mics.push(mic);
            Ok(())
        }"#;
    assert_eq!(rules(guards), [""; 0]);

    // A guard on an arm that matches the action reads the action.
    let guard = r#"
        fn apply(inv: &mut MicInventory, command: Command) {
            match command {
                Command::Clear if inv.mics.is_empty() => inv.permission = Permission::Denied,
                _ => {}
            }
        }"#;
    assert_eq!(rules(guard), [""; 0]);

    // Taking the next item from a queue on the source reads an event.
    let drain = r#"
        fn drain(inv: &mut MicInventory) {
            while let Some(mic) = inv.mics.pop() { inv.permission = mic.permission; }
        }"#;
    assert_eq!(rules(drain), [""; 0]);

    // A callback decides for its caller. What is stored in the record the
    // event finds is still source state.
    let selected = r#"
        fn settle(inv: &mut MicInventory, event: &Settled, keep: impl Fn(&Mic) -> bool) {
            let Some(mic) = inv.mics.get_mut(event.index) else { return };
            if mic.live { mic.live = false; }
            if keep(&event.mic) { inv.mics.clear(); }
        }"#;
    assert_eq!(rules(selected), ["decides-outside-memo"]);

    // Each part of a condition is a test of its own: stored state beside a
    // test of the event still decides.
    let beside = r#"
        fn settle(inv: &mut MicInventory, event: &Settled) {
            if inv.mics.is_empty() && event.last { inv.permission = Permission::Denied; }
        }"#;
    assert_eq!(rules(beside), ["decides-outside-memo"]);

    // A call through a module names the free function, not a method of
    // the same name on the caller's type.
    let qualified = r#"
        mod store { pub fn install(inv: &mut MicInventory) { inv.mics.clear(); } }
        pub struct Engine { model: MicInventory }
        impl Engine {
            fn install(&self) -> MicAction { mic_action(MicsInput::new(&self.model)) }
            fn execute_clear(&mut self) { store::install(&mut self.model); }
        }"#;
    assert_eq!(rules(qualified), [""; 0]);

    // A memo asked with an answer already worked out of a source only
    // echoes the decision made at the call.
    let echoed = r#"
        fn finish(inv: &MicInventory, event: &Settled) -> MicAction {
            mic_action(inv.mics.contains(&event.mic))
        }"#;
    assert_eq!(rules(echoed), ["derives-outside-memo"]);

    // A step that tests the source and leaves the write to a helper has
    // only moved the write: the decision is still outside a memo.
    let sequenced = r#"
        fn execute_clear(inv: &mut MicInventory) { inv.mics.clear(); }
        fn finish(inv: &mut MicInventory, event: &Settled) {
            if inv.mics.contains(&event.mic) { execute_clear(inv); }
        }"#;
    assert_eq!(rules(sequenced), ["decides-outside-memo"]);

    // The command says which record. What is stored there is source state.
    let keyed = r#"
        fn suspend(inv: &mut MicInventory, id: usize) {
            if !inv.mics[id].live { inv.mics[id].live = true; }
        }
        fn found(inv: &mut MicInventory, id: usize) {
            if let Some(mic) = inv.mics.get_mut(id) { mic.live = true; }
        }"#;
    assert_eq!(rules(keyed), ["decides-outside-memo"]);
}

#[test]
fn execute_writes_its_intent() {
    let breach = r#"
        impl MicDriver {
            pub fn execute_close(&self, action: MicAction, cap: &mut MicCapture) {
                self.platform.close();
            }
        }"#;
    assert_eq!(rules(breach), ["execute-no-intent"]);
}

#[test]
fn a_source_has_one_writer() {
    let second_type = r#"
        pub struct ResetDriver;
        impl ResetDriver {
            fn reset(&self, inv: &mut MicInventory) { inv.mics.clear(); }
        }
        // A plan the runtime applies is dispatch, not a second owner.
        pub struct Revoke;
        impl Revoke {
            fn apply(self, inv: &mut MicInventory) { inv.mics.clear(); }
        }"#;
    let found = findings(second_type);
    assert_eq!(found.len(), 1);
    assert_eq!(
        found[0].message,
        "`ResetDriver::reset` writes `MicInventory`, which `MicDriver` owns"
    );

    // A helper beside the driver belongs to it.
    let helper =
        "fn forget(inv: &mut MicInventory, id: MicId) { inv.mics.retain(|m| m.id != id); }";
    assert_eq!(rules(helper), [""; 0]);

    let driver = (
        "crates/driver-mic/core/src/lib.rs".to_owned(),
        SHARED.to_owned(),
    );
    let runtime = (
        "crates/runtime/src/lib.rs".to_owned(),
        "fn revoke(inv: &mut MicInventory) { inv.mics.clear(); }".to_owned(),
    );
    let manifest =
        |dir: &str, name: &str| (dir.to_owned(), format!("[package]\nname = \"{name}\"\n"));
    let manifests = [
        manifest("crates/driver-mic/core", "driver-mic-core"),
        manifest("crates/runtime", "runtime"),
    ];
    let found = check_files(&[driver, runtime], &manifests, &Config::default());
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].file, "crates/runtime/src/lib.rs");
    assert_eq!(found[0].rule.id, "single-writer");
}

#[test]
fn a_write_through_a_source_field_is_seen() {
    let code = r#"
        pub struct Engine { inventory: MicInventory }
        impl Engine {
            fn revoke(&mut self) {
                if self.inventory.mics.is_empty() {
                    self.inventory.permission = Permission::Denied;
                }
            }
        }"#;
    assert_eq!(rules(code), ["decides-outside-memo"]);

    let through_a_local = r#"
        fn rename(inv: &mut MicInventory, name: String) {
            let mic = &mut inv.mics[0];
            let _ = mic_action(MicsInput::new(inv));
            mic.name = name;
        }"#;
    assert_eq!(rules(through_a_local), ["phase-mix"]);
}

#[test]
fn crates_depend_downward() {
    let manifest = |dir: &str, name: &str, dependencies: &str| {
        let text = format!("[package]\nname = \"{name}\"\n[dependencies]\n{dependencies}\n");
        (dir.to_owned(), text)
    };
    let workspace = (
        String::new(),
        "[workspace.dependencies]\nmic-core = { path = \"crates/driver-mic/core\" }\n".to_owned(),
    );
    let manifests = [
        workspace,
        manifest("crates/state-prefs", "prefs", "mic-core.workspace = true"),
        manifest(
            "crates/driver-mic/core",
            "mic-core",
            "mic-native = { path = \"../native\" }",
        ),
        manifest("crates/driver-mic/native", "mic-native", ""),
        manifest(
            "crates/driver-cam/core",
            "cam-core",
            "prefs = { path = \"../../state-prefs\" }",
        ),
        manifest(
            "crates/runtime",
            "runtime",
            "cam-core = { path = \"../driver-cam/core\" }",
        ),
    ];
    let found = check_files(&[], &manifests, &Config::default());
    let messages: Vec<&str> = found.iter().map(|f| f.message.as_str()).collect();
    assert_eq!(
        messages,
        [
            "`cam-core` depends on `prefs`: a driver knows no user-decision source: shared value types \
             live in a primitive crate",
            "`cam-core` depends on `mic-core` through `prefs`: drivers must not know about each other",
            "`cam-core` depends on `mic-native` through `prefs`: a core crate knows nothing about any platform",
            "`mic-core` depends on `mic-native`: a core crate knows nothing about any platform",
            "`prefs` depends on `mic-core`: a state crate depends on no platform, driver or runtime crate",
            "`prefs` depends on `mic-native` through `mic-core`: a state crate depends on no platform, \
             driver or runtime crate",
        ]
    );
    assert_eq!(
        (found[3].file.as_str(), found[3].line),
        ("crates/driver-mic/core/Cargo.toml", 4)
    );
}

#[test]
fn derivation_belongs_in_memos() {
    let unmemoized = r#"
        fn should_open(inv: &MicInventory) -> bool {
            match mic_action(MicsInput::new(inv)) {
                MicAction::Open(_) => true,
                MicAction::Noop => false,
            }
        }"#;
    assert_eq!(rules(unmemoized), ["derives-outside-memo"]);

    let on_the_source = r#"
        impl MicInventory {
            pub fn live(&self) -> usize { self.mics.iter().filter(|m| m.live).count() }
        }"#;
    assert_eq!(rules(on_the_source), ["derives-outside-memo"]);
    // A snapshot that holds a source whole is that source.
    let snapshot = r#"
        pub struct Published { pub inventory: std::sync::Arc<MicInventory>, pub at: u64 }
        impl Published {
            pub fn live(&self) -> usize {
                self.inventory.mics.iter().filter(|m| m.live).count()
            }
        }"#;
    assert_eq!(rules(snapshot), ["derives-outside-memo"]);
    // An input handed to a plain function is a memo's body without the memo.
    let keyed = r#"
        fn chosen(input: &MicsInput) -> Option<MicId> {
            input.mics.iter().find(|mic| mic.live).map(|mic| mic.id)
        }
        fn pick(inv: &MicInventory) -> Option<MicId> { chosen(&MicsInput::new(inv)) }"#;
    assert!(rules(keyed).contains(&"derives-outside-memo"));
    // Checks written out one by one are a set the code fixes.
    let listed = r#"
        impl MicInventory {
            pub fn taken(&self, id: &MicId) -> bool {
                [self.mics.contains(id), self.spare.contains(id)].iter().any(|taken| *taken)
            }
        }"#;
    assert_eq!(rules(listed), [""; 0]);
    let accessor = r#"
        impl MicInventory {
            pub fn named(&self, id: usize) -> Option<&str> {
                self.mics.get(id).map(|mic| mic.name.as_str())
            }
        }"#;
    assert_eq!(rules(accessor), [""; 0]);

    // Passing a memo's answer on, or a memo over plain values, decides nothing.
    let passes_on = r#"
        #[drv::memo(lru = 8)]
        fn first_due(cron: &str, after: u64) -> Option<u64> { None }
        fn action(inv: &MicInventory) -> Result<MicAction, Error> {
            validate(inv)?;
            Ok(mic_action(MicsInput::new(inv)))
        }
        fn due(cron: &str, now: u64) -> bool {
            match first_due(cron, now) { Some(at) => at <= now, None => false }
        }"#;
    assert_eq!(rules(passes_on), [""; 0]);

    // `let .. else` on a memo's answer is a branch too.
    let let_else = r#"
        fn opened(inv: &MicInventory) -> Option<MicId> {
            let action = mic_action(MicsInput::new(inv));
            let MicAction::Open(id) = action else { return None };
            Some(id)
        }"#;
    assert_eq!(rules(let_else), ["derives-outside-memo"]);

    // A plain function given a source works a fact out of it.
    let from_source = r#"
        fn live(inv: &MicInventory) -> Vec<&Mic> { inv.mics.iter().filter(|m| m.live).collect() }
        fn named(inv: &MicInventory, id: usize) -> Option<&Mic> { inv.mics.get(id) }"#;
    assert_eq!(rules(from_source), ["derives-outside-memo"]);
    // So does one that tests the source, behind a shared reference too.
    let tests_source = r#"
        fn ready(inv: &MicInventory, wanted: usize) -> bool { inv.live == wanted && !inv.muted }
        fn label(inv: &MicInventory) -> &str { if inv.muted { "muted" } else { "live" } }
        fn name(inv: &MicInventory) -> &str { inv.name.as_str() }"#;
    assert_eq!(rules(tests_source), ["derives-outside-memo"; 2]);
    // A source compared with an input is cache-key plumbing.
    let cache_key = r#"
        fn same(inv: &MicInventory, o: &MicsInput) -> bool { inv.live == o.live }"#;
    assert_eq!(rules(cache_key), [""; 0]);

    // A helper that only memos call is already cached.
    let inside = r#"
        fn pick(inv: &MicInventory) -> bool {
            match mic_action(MicsInput::new(inv)) { MicAction::Open(_) => true, _ => false }
        }
        #[drv::memo(single)]
        fn picked<'a>(inv: MicsInput<'a>, all: &'a MicInventory) -> bool { pick(all) }"#;
    assert_eq!(rules(inside), [""; 0]);

    // A decision on a memo reached through a plain function, inside a closure.
    let through_a_helper = r#"
        fn opens(inv: &MicInventory) -> bool { matches!(mic_action(MicsInput::new(inv)), MicAction::Open(_)) }
        fn opening(all: &[MicInventory]) -> Vec<&MicInventory> {
            all.iter().filter(|inv| opens(inv)).collect()
        }"#;
    assert_eq!(rules(through_a_helper), ["derives-outside-memo"; 2]);

    let in_the_view = r#"
        pub struct Tiles { tiles: Vec<Tile> }
        #[drv::memo(single)]
        fn tiles<'a>(inv: MicsInput<'a>) -> Tiles { todo!() }
        fn render(model: &Tiles) -> String {
            format!("{} live", model.tiles.iter().filter(|t| t.live).count())
        }"#;
    assert_eq!(
        rules(in_the_view),
        ["derives-outside-memo", "derives-outside-memo"]
    );

    // A set the code fixes is not data: choosing among it derives nothing.
    let fixed = r#"
        #[drv::memo(single)]
        fn kinds<'a>(inv: MicsInput<'a>) -> [Kind; 5] { todo!() }
        fn shown(kinds: &[Kind; 5]) -> usize { kinds.iter().filter(|k| k.on).count() }"#;
    assert_eq!(rules(fixed), [""; 0]);

    // A container or an alias names no memo output, and `Option::filter`
    // derives nothing.
    let not_a_view = r#"
        pub type Time = u64;
        #[drv::memo(single)]
        fn counts<'a>(inv: MicsInput<'a>) -> Map<usize> { todo!() }
        #[drv::memo(single)]
        fn deadline<'a>(inv: MicsInput<'a>) -> Option<Time> { None }
        fn taken(runs: &Map<Run>) -> usize { runs.values().filter(|r| r.live).count() }
        fn later(now: Time, sent: Option<Time>) -> Option<Time> { sent.filter(|at| *at > now) }
        fn picked(model: &Tiles) -> Option<&Tile> { model.first.as_ref().filter(|t| t.live) }"#;
    assert_eq!(
        rules(&format!("{in_the_view}{not_a_view}")),
        ["derives-outside-memo", "derives-outside-memo"]
    );

    let sleeps = r#"
        fn run(wake: &Wake) {
            loop {
                std::thread::sleep(std::time::Duration::from_millis(50));
                let _ = wake.rx.recv_timeout(next_deadline());
            }
        }"#;
    assert_eq!(rules(sleeps), ["fixed-sleep"]);

    // A system call that looks again after a fixed time is the same wait.
    let polls = r#"
        fn ended(fd: &mut libc::pollfd) -> bool {
            unsafe { libc::poll(fd, 1, 100) > 0 }
        }
        fn exited(fd: &mut libc::pollfd) -> bool {
            unsafe { libc::poll(fd, 1, -1) > 0 }
        }
        fn looks(fd: &mut libc::pollfd, deadline: i32) -> bool {
            unsafe { libc::poll(fd, 1, 0) > 0 || libc::poll(fd, 1, deadline) > 0 }
        }"#;
    assert_eq!(rules(polls), ["fixed-sleep"]);
}

#[test]
fn markers_assign_roles_and_allow_with_a_reason() {
    let source = r#"
        // drv: source
        #[derive(Default)]
        pub struct Clock { pub now: u64 }
        fn tick(clock: &mut Clock) {
            if clock.now == 0 { clock.now = 1; }
        }"#;
    assert_eq!(rules(source), ["decides-outside-memo"]);

    let allowed = r#"
        // drv: source
        pub struct Clock { pub now: u64 }
        fn tick(clock: &mut Clock) {
            // drv: allow(decides-outside-memo) the first tick has no previous time
            if clock.now == 0 { clock.now = 1; }
        }"#;
    assert_eq!(rules(allowed), [""; 0]);

    let execute = r#"
        impl MicDriver {
            // drv: execute
            pub fn close(&self, cap: &mut MicCapture) { self.platform.close(); }
        }"#;
    assert_eq!(rules(execute), ["execute-no-intent"]);

    let misused = r#"
        // drv: allow(decides-outside-memo)
        fn one() {}
        // drv: allow(no-such-rule) because
        fn two() {}
        // drv: allow(phase-mix) nothing here mixes phases
        fn three() {}
        // drv: sauce
        fn four() {
            // drv: source
            let _ = 1;
        }"#;
    assert_eq!(rules(misused), ["marker"; 5]);

    let quoted = r#"
        /// Mark a type with `// drv: sauce`.
        fn help() -> &'static str { "write // drv: sauce above it" }"#;
    assert_eq!(rules(quoted), [""; 0]);
}

#[test]
fn test_code_and_unparsable_files_are_handled() {
    let tests = r#"
        #[cfg(test)]
        mod tests {
            fn poke(inv: &mut MicInventory) { if inv.mics.is_empty() { inv.mics.clear(); } }
        }"#;
    assert_eq!(rules(tests), [""; 0]);
    assert_eq!(rules("fn broken( {"), ["parse"]);
}

#[test]
fn a_baseline_accepts_known_errors_and_nothing_new() {
    let one = "fn a(inv: &mut MicInventory) { if inv.mics.is_empty() { inv.mics.clear(); } }";
    let two = format!(
        "{one}\nfn b(inv: &mut MicInventory) {{ if inv.mics.is_empty() {{ inv.mics.clear(); }} }}"
    );
    let baseline = Baseline::parse(&Baseline::of(&findings(one)).render()).unwrap();
    let found = findings(&two);
    assert_eq!(baseline.accepts(&found), [true, false]);
    let text = report::text(&found, &baseline.accepts(&found));
    assert!(text
        .starts_with("error[decides-outside-memo]: `b` decides from source state during ingest"));
    assert!(text.ends_with("1 errors, 1 in the baseline, 0 suspects\n"));
    assert!(report::json(&found, &[true, false]).contains("\"item\":\"a\",\"message\""));

    // A brief gives a reviewer the question, what does not excuse the code
    // and the code itself, for the findings outside the baseline.
    let brief = report::brief(&found, &baseline.accepts(&found), |_| {
        Some(format!("{SHARED}{two}"))
    });
    assert!(brief.contains("## 1. decides-outside-memo (error)"));
    assert!(!brief.contains("## 2."));
    assert!(brief.contains("Question  Does the branch condition compare against what the event"));
    assert!(brief.contains("No excuse Initialisation,"));
    let marked = brief.lines().find(|line| line.starts_with('>')).unwrap();
    assert!(marked.contains("| fn b(inv: &mut MicInventory)"));
    for rule in drv_check::rules::RULES {
        assert!(rule.question.ends_with('?'), "{}", rule.id);
    }
}
