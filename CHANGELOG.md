# Changelog

Summoner is pre-1.0: a minor release may change the public API. Each such change is listed here.

## 0.4.3

### Added

- `summoner_proto::plugin::PluginKey`: a plug-in's own identity, a VST3 class by its class id or an Audio Unit by
  its three codes, with its one text form (`vst3:` and 32 lowercase hex digits; `au:` and three groups of 8
  lowercase hex digits joined by `-`): `PluginKey::parse` accepts exactly that form, `PluginKey::to_text` writes it,
  and the two round-trip.
- `summoner_proto::plugin::au_code_bytes`: the Audio Unit code rule (each code non-zero, each byte printable ASCII
  and none of `,` `:` `/`), its error naming the code and the byte, never the value. `summoner_scan::class_facts`
  uses both.

### Fixed

- `summoner-scan`: a connection reset on the scan child's channel ends the stream as end of file does (clean
  between frames, half a frame inside one), so the child's exit decides the verdict. Linux reports a reset where
  macOS reports end of file when the child closes its end with bytes unread; it used to be a fault, and after the
  scan's receipt a strike against the plug-in. Every other receive error is still a fault.

### Documentation

- `summoner-rt`: the doorbell words' accessors (a chain's block sequence, its acknowledgement, a ring group's hub)
  say that every ring changes the word's low 32 bits, which runecraft-ipc's Linux futex compares, and why each
  word keeps it.

### Tests and CI

- `summoner-scan/tests/class_facts_examples.rs`: `class_facts`'s examples, one test per row.
- `PluginKey` and `au_code_bytes`: their examples and the round trip both ways; the mutants
  `mutant_plugin_key_uppercase_ok` and `mutant_au_code_zero_ok` each turn them red.
- The scan reader's reset rule is tested without a child process; its mutant, `mutant_scan_reset_struck`, turns a
  reset back into a fault.

## 0.4.2

### Added

- `summoner-testkit` on Windows: the fake host's scan mode (`--scan`) runs under the scan supervisor
  (`summoner_scan::scan`). Its argv is the channel and stderr pipe names, then `--scan --parent-pid <pid>` and the
  same optional flags, checked as on unix (a wrong argv is exit 2; a `hello` that does not say `fds: 0` exit 4); the
  conversation is the same, over the same channel layer; the parent watch is the kill-on-close job rule the live mode
  uses. Every `SUMMONER_FAKE_SCAN` knob works there except `escapee=1`, `escapee-socket=1`, `grandchild=1` and
  `crashlog@<phase>`, which stay unix only (on Windows a script naming one is a usage exit naming the knob). On
  Windows `kill@<phase>`, `kill-if=` and `end=midframe` end the child with `terminate_self(9)`, which the supervisor
  reports as `Crashed { exit_code: Some(9) }` (unix: `Crashed { os_code: Signal(9) }`; both are crashes), and
  `class=gain` describes the lab gain's Windows VST3 class. Unix behaviour is unchanged.

### Tests and CI

- `summoner-testkit/tests/scan_mode_supervisor.rs` runs the scan supervisor against the fake's scan mode on every OS
  (the gain class, a usage exit as a host fault, a kill as a crash per OS, a step timeout, `kill-if=`, a Unix-only
  knob); `summoner-scan` is a dev-dependency of `summoner-testkit`. Its mutants, `mutant_fake_scan_kill_exits_zero`
  and `mutant_fake_scan_ignores_pipes`, each turn it red on Windows.

## Unreleased

### Added

- Linux (x86-64): `summoner-sys` and the host program build, and their tests pass in CI; loading a real plugin on
  Linux is not yet covered by CI. VST3 bundles load from `Contents/x86_64-linux/<name>.so` through a per-platform
  module loader (`dlopen` with `RTLD_LOCAL | RTLD_NODELETE` on Linux, so a plugin's code stays mapped after it is
  closed; CFBundle on macOS as before). Process exits are watched through a pidfd. The loaded-image list comes from
  the loader (`dl_iterate_phdr`) checked against `/proc/self/maps`, and an image is matched to the bundle's executable
  by its file identity (device and inode), never by its path's text. System libraries are trusted under `/usr/lib`,
  `/usr/lib64`, `/lib` and `/lib64`, reached without symbolic links and owned by root. Editor windows (`editor::dylib_path` included),
  the thread QoS class and Audio Units answer a typed `Unsupported` on Linux. Other Linux architectures are refused
  at build time.
- `summoner_sys::vst3::check_executable`: checks a bundle's executable before it is loaded (on Linux, a little-endian
  x86-64 ELF shared object; on macOS a typed `Unsupported`, since the probe checks Mach-O slices itself).
- `summoner_sys::vst3::Error::Unsupported`, on every platform.
- `summoner_sys::images::try_loaded`: the loaded images, or the error that kept them from being observed.
- `summoner_sys::exit_watch::ExitWatch::new` on Linux: a kernel without `pidfd_open` is a typed `Unsupported` error
  (was the raw OS error).
- Linux CI tests the host program and `summoner-sys` (without lab plugins).
- Linux lab plugins: `tools/build-plugins.sh` builds the testkit's VST3 gain and synth on x86-64 Linux, plus two
  lifecycle fixtures (a bundle without the module entry points, and one whose `ModuleEntry` refuses). Linux CI builds
  them and requires the bundle-loading tests that use them: a real VST3 loads through the dev gate, and both refusals
  are typed with the module left mapped. Linux CI also covers a pidfd that sees an exit before the reap, the PID
  check, the loader's image list, the QoS answer and the stderr crash record.
- Windows (x86-64): `summoner-sys` builds and its tests pass natively. The crash log keeps its format through a
  vectored exception filter and a panic hook; process exits are watched through a process handle; the plugin gate
  takes drive paths (`C:\...`, `\` only; no verbatim, UNC, device or reserved names), treats junctions as links and
  checks a file's hard-link count through its handle; loaded modules are named by the file actually mapped. The
  thread QoS class answers a typed `Unsupported` on Windows.
- `summoner_sys::crash::Fatal`, `crash::record_fatal` and `crash::fatal_on_escape`, on every platform (on unix
  `record_fatal` writes nothing and `fatal_on_escape` only runs its closure).
- `summoner_sys::job` (Windows only, deliberately): `in_kill_on_close_job`, the host program's orphan rule there.
- Windows (x86-64): the host program builds and runs under the supervisor. Its control channel is the named pipe
  the supervisor passes as its first argument (its stderr pipe the second; nothing is inherited); a `hello` carries
  the child page and its hub set's object (2), a `chain.load` its region, the region's two doorbell events and the
  chain's waiter event (4), and another count is a mismatched pair (`hello`: exit 6; `chain.load`: the load fails
  `pairMismatch`); a `chain.load` without `fanSlot` fails `fan_slot_missing`. Outside a kill-on-close job the host
  refuses to run (exit 3, "not in a kill-on-close job"). `summoner_sys::editor` exists on Windows and answers a
  typed `Unsupported`, as on Linux; Audio Units answer `Unsupported`. Windows CI runs the host's tests, including
  the process-model tests (no inherited handle, exact rights, the refusals leaking no handle, the host dying with its
  parent). Loading a real plugin on Windows is not yet covered by CI (no lab plugins are built there yet).
- `summoner-testkit` on Windows: the fake host's live mode runs under the supervisor (the named pipe, the frames'
  objects, each chain's waiter endpoints on the page's hubs, the kill-on-close job rule). Its scan mode, and the
  knobs that need unix descriptors, sessions or process groups, refuse on Windows with a usage error.
- Windows (x86-64): the VST3 shim builds, with a module loader that loads `<name>.vst3\Contents\x86_64-win\<name>.vst3`
  by its absolute path (`LoadLibraryExW`, then `GetPluginFactory`), refuses a single-file `.vst3` or a reparse point,
  and keeps a module mapped once opened (pinned, as `RTLD_NODELETE` does on Linux; a test opens and closes one);
  `summoner_sys::vst3::check_executable` checks, without loading it, that the file is an x86-64 DLL in the 64-bit PE
  format (the Windows probe calls it before its load); the plugin editor answers a typed `Unsupported` on
  Windows. `summoner-format-vst3` builds and its tests pass. CI on Windows proves that these crates
  compile, lint clean and pass their unit tests; loading a real plugin, the editor, a plugin sandbox and audio devices
  on Windows are not yet covered by CI.
- Windows (x86-64): `summoner-scan` builds and its tests pass: the scan group is the child's job object (its member
  processes are the job's list, its output is polled through its pipe), where unix uses a process group. Escapees are
  not observable on Windows (a process started outside the job on a member's behalf is not seen), so the report's list
  is empty there; the bound-socket tests (and their mutants) run on unix only.
  `summoner-probe` builds and its tests pass: on Windows its architecture check is `vst3::check_executable` (an x86-64
  DLL in the 64-bit PE format) and Audio Units are refused (`Reason::NotFound`). CI on Windows compiles, lints and unit
  tests both; a real plugin scan on Windows is not yet covered by CI.
- Summoner now pins an unreleased `runecraft-audio-core` main revision (for `runecraft-ipc`'s Windows job process list
  and pipe poll): a Summoner release needs a runecraft release first.
- `summoner_sys::crash::arm_this_thread`: gives the calling thread the stack the crash handler needs (Linux: an
  alternate signal stack sized for two kernel signal frames and the handler, unmapped when the thread ends; macOS:
  std's stack already suffices; Windows: the thread's stack guarantee is raised). It allocates: call it first thing in
  a thread, never on an audio callback. The host program calls it at the start of every thread it starts.
- `summoner_proc::Notice::Awaiting` and `Notice::Unapplied`, with `summoner_proc::RESTART_WATCH` (2 s) and
  `RESTART_WATCH_POLL` (10 ms): a plugin that announced a latency change its reported latency does not show yet keeps
  watching it, and the host polls at the watch's pace meanwhile; a change that never shows ends the watch once.
- Render finalization (protocol control frame `chain.finalizeRender`, `codec::kind::CHAIN_FINALIZE_RENDER` = 36):
  after a render pass the host asks the child for a correlated verdict on the pass's last block,
  `codec::RenderVerdict` (`Clean`; `Incomplete { slot, reason }` with `codec::IncompleteTake::{Pending, Forced,
  Abandoned}`; `WrongAck`; `WrongChain`), offered at hello (`HelloReply::finalize_render`). On the host side:
  `supervisor::Command::FinalizeRender` and `supervisor::FinalizeError`; `render::Fault` and `render::RenderError` gain
  `HandoverPending { slot }` and `HandoverIncomplete { slot, forced }`. A render set's latency handover is never
  forced: `handover::force_bound` answers `None` for one, and its take is abandoned only past
  `handover::TAKE_HORIZON_RENDER` (33 s).
- Parameter-edit receipts (protocol 4.2, `codec::PARAM_EDIT_RECEIPTS_PROTOCOL`), negotiated at hello
  (`Hello::param_edit_receipts`, `HelloReply::param_edit_receipts`, `HelloReply::confirms_param_edit_receipts`;
  `supervisor::Config::request_param_edit_receipts`): an accepted `param.set` answers the edit's sequence
  (`ParamSetReply::param_edit_seq`; correlated by request id through `supervisor::Command::ParamSetCorrelated` and
  `Event::ParamSetCorrelated`), and a state read answers the accepted edit prefix those exact component bytes hold
  (`StateGetReply::applied_param_edit_seq`). The VST3 host counts an edit delivered only when a processed block took
  it, proves a prefix only when every edited parameter is delivered, and voids earlier proof when the component state
  or the processor is replaced; a block's deliveries are voided only by a replacement during that block, not by an
  edit of another parameter. `summoner_proc::Plugin::host_set_with_edit_receipt` and
  `get_state_chunks_with_edit_receipt` carry them.
- `supervisor::Command::VerifyRenderEdit` (whether a render set's component holds an edit sequence) and
  `supervisor::Command::CaptureRenderEdit` (the same proof, answered with exactly the component bytes that proved it).
- `summoner-testkit`'s fake host: VST3-processor doubles for receipts (`deliver-on-block`, `never-delivers`,
  `live-unproven`, `deliveries=<n>`), edit-answer timing (`slow-set=<ms>`, `event-before-set-ack`, `refuse-after=<n>`)
  and render finalization; a VST3-processor double takes its own VST3-framed state back on `state.set`.

### Changed (breaking, on macOS)

- `summoner_sys::images::loaded` is removed; use `try_loaded`, which returns the observation error instead of
  panicking (`loaded()` returned `Vec<PathBuf>`, `try_loaded()` returns `io::Result<Vec<PathBuf>>`).

### Removed (breaking, on macOS)

- `summoner_sys::dyld` (and `dyld::images`) is no longer public: it is macOS's body of the loaded-image list; read
  the list through `images::try_loaded`.

### Fixed

- Windows: VST3 class IDs cross the SDK boundary in their canonical byte order. The SDK keeps a class ID in COM
  field order on Windows (Data1, Data2 and Data3 little-endian), so the factory's class IDs are converted on the
  way out and a class ID is converted back before `createInstance`. macOS and Linux are unchanged (the identity),
  and stored class IDs keep their bytes.
- Linux: a fatal signal raised inside the crash handler now dies of that second signal with one log, as documented,
  on every thread the host program starts. The handler's buffers moved off the alternate signal stack into one
  static, and each host thread gets an alternate stack sized for two kernel signal frames and the handler (at least
  64 KiB; `crash::arm_this_thread`): on a CPU with AMX, one frame is about 12 KiB and std's stack holds only one. The
  arming thread's stack stays for the process's lifetime, so a fault in a plugin's exit-time destructor is still
  logged; another thread's is disabled, then unmapped, when it ends. A thread a plugin creates itself still has std's
  stack (or none).
- A VST3 `kLatencyChanged` raised before the processor's latency moves is no longer lost. It was taken as "nothing
  changed" at the poll that saw it, so the later move was never applied (no re-activation, no `latency.changed`); it
  is now watched for up to 2 s from the newest restart, and the re-activation runs when the latency moves. If it never
  moves, the host records `slot.restart_unapplied` (rate limited: the first, then at most one a minute per slot, with
  a count) and nothing changes. A `kLatencyChanged` a plugin raises inside the host's own prepare or re-activation is
  answered by the latency read there and dropped, as before.
- `summoner-sys`'s quickstart accepts the typed `Unsupported` that `qos::current()` returns on Linux.
- The build-time dev plugin roots (`SUMMONER_DEV_PLUGIN_ROOTS`) accept Windows paths: entries are separated by the
  target's own path-list separator, so a drive letter is no longer read as two entries.

### Tests and CI

- The host's macOS-only tests are gated to macOS, and their Linux answers are pinned for when the host builds there.
  The realtime arena's unwired mode is tested below the memlock limit in a child process.
- The lab's two-entry AU fixture is described by its codes alone, and every code position of an entry pick is
  probed. Unix class-ID identity is pinned at the Rust ABI.

## 0.4.1

### Fixed

- The plugin-latency handover tests no longer fail on slow CI runners: a forced take is judged by the driver's block
  gap and checked for its own shape, and the crossfade bound is proved on a clean take (the bound is unchanged). No
  library change.

## 0.4.0

### Added

- `summoner_rt::ChildPage::receive_hub_endpoints(slot, objs)`: the child's waiter endpoints on every ring group's
  hub in one call, on every platform, as `summoner_rt::HubEndpoints` (`#[non_exhaustive]`; `get(group)`, `len`),
  taking the chain load's objects (none on unix; on Windows the slot's event). The thread waits on the endpoint of
  the group it reads, so an unpark into another group needs nothing new.
- `summoner_rt::ChildPage::hub_waiter_objects(slot)`: the host side's objects for a chain's waiter slot (none on
  unix), for the chain load message.
- Windows: the host gives each chain a waiter slot unique on its child page (`chain.load`'s `fanSlot`) and refuses
  a chain past the page's 64 slots, loudly. On unix nothing changes: the hello and `chain.load` bytes are the same.

### Fixed

- The plugin host's latency handover (a VST3 that changes its latency at runtime and asks to be re-activated): the
  bypass signal now keeps the latency the processor had when the handover began, through the drain, the time out and
  the return fade. It used to move to the new latency at the return fade's first frame, where the bypass is at full
  level: an audible click, up to the signal's whole swing, on every such change.
- The same handover, twice in a row (a second latency change while the first handover's processor is out): the
  second handover's bypass plays at the latency the first one left, not at the first one's starting latency.
- The same handover on a disabled slot: its return now crossfades into the disabled slot's bypass at the new
  latency. It used to fade to the plugin's own (fresh, silent) output, after which the bypass cut in at once.

### Known issues

- A disabled AU slot whose latency changes moves its bypass to the new latency without a fade (AU latency changes
  run no handover). To be fixed in 0.5.

## 0.3.0

### Changed (breaking, for C users of a header generated from the field tables)

- `summoner_proto::layout::CHILD_PAGE_FIELDS`: the child page's reserved block at +512 (64 `u64` words) is named
  `reserved_host` (it was `reserved_core`). A rename only: its offset, its size, the page's layout and the wire bytes
  are unchanged, and no Rust item changed. C code that names the field must use the new name.

### Added

- `fuzz/`: a cargo-fuzz harness with two targets, `bridge_frame` (the frame codec, the admission gate, the typed
  metas and the scan's form B) and `state_blob` (the stored state-blob parser). It needs a nightly toolchain and
  `cargo-fuzz`; it is not a workspace member.

### Changed

- Documentation: `summoner_proto::codec::form_b` now says what the decoder does with a form B line holding an unknown
  key: it is accepted (the field dropped and noted, the protocol's additive rule) and only such a line skips the
  canonical-bytes check. The old text said it was refused. No behaviour change.

### Fixed

- `summoner-rt`: a render set's RAM admission works on Linux: it reads the child's resident size and the available
  memory there (Runecraft 0.3's Linux bodies), where every render set used to be refused.

## 0.2.0

### Changed (breaking)

The host side of the protocol is now called "host" in every public name (it was "core"):

| 0.1 | 0.2 |
|---|---|
| `summoner_proto::codec::Direction::ToCore` | `Direction::ToHost` |
| `summoner_proto::codec::check_to_core` | `check_to_host` |
| `summoner_scan::scan::ScanEnd::CoreFault` | `ScanEnd::HostFault` |
| `summoner_scan::scan::ScanCounters::core_faults` | `ScanCounters::host_faults` |
| `summoner::supervisor::DownReason::Incompatible::core_protocol` | `Incompatible::host_protocol` |

- `summoner_rt::render::Fault::WaitFailed` and `RenderError::WaitFailed`: the render worker's wait for a block's ack
  failed at the OS level (`Waited::Failed`, Runecraft 0.2). The block fails and the exchange is spent, as for a
  timeout.

- `summoner_proto::codec::MAX_FRAME_FDS` is 4 on Windows (the hub set's section and a waiter's event ride with a
  frame there); 2 elsewhere, as before.

The renames are renames only: the wire bytes, the shared-memory layout and the protocol version (4.x) are unchanged, so a 0.1 child
and a 0.2 host (or the reverse) still speak to each other.

### Changed

- Messages: a few refusal and log texts now say "the host" and plain words where they cited internal design labels
  (the scan's over-limit, count and line limits; the `log.set` expiry rule; the AU code refusals).
- Documentation: comments and docs explain the design in words instead of citing internal design labels and
  documents; the realtime rules N1 to N12 are defined in Runecraft's `docs/realtime-rules.md`.
- The `summoner-proto` description no longer claims a C header generator: the crate ships the field tables a header
  can be generated from.

## 0.1.0

The first public release.
