# Runtime spike

Can Wasmtime carry Parlo's plugins? This nested workspace answers with measurements. It lives on `dev/plugin-spike` and is never merged. The modules under `host/src/runtime/` were written to be lifted into Parlo.

**Every measurement the design depends on passes on Linux, Windows and macOS.** One other misses: M12 on macOS. One has no answer: M17.

## Results

Commit `8c1055ccd158af84fc80108ca8b7dfdbed9274a4`, [run 52375731473](https://github.com/drecchia/parlo/actions/runs/52375731473), 2026-12-28, on GitHub's runners: 4 processors on Linux and Windows, 3 on macOS.

| | |
|---|---|
| Wasmtime, `wasmtime-wasi` | 52.0.1 |
| `wit-bindgen` | 0.64.1 |
| Rust | 1.100.1 (`rust-toolchain.toml`), Parlo's release profile |
| Guest | 3,009,227 bytes (`guest-next` 230,458; `guest-opus` 616,130) |

| Id | Measurement | Pass | Design | linux x86_64 | windows x86_64 | macos aarch64 |
|---|---|---|---|---|---|---|
| M1 | size of the host over the baseline | <= 25 MB |  | 12.468 MB | 11.32 MB | 8.479 MB |
| M2 | cold compile of the guest | <= 2 s |  | 881.342 ms | 1099.193 ms | 750.256 ms |
| M3 | cached artifact loaded and instantiated | <= 50 ms |  | 3.364 ms | 3.738 ms | 2.913 ms |
| M4 | memory of one idle instance, of 10 | <= 10 MB |  | 0.956 MB | 1.319 MB | 1.317 MB |
| M5 | 10,000 hook round trips, p99 | <= 1 ms |  | 0.05 ms | 0.045 ms | 0.049 ms |
| M6 | 3 dispatches waiting 200 ms at once | < 350 ms | yes | 201.959 ms | 210.427 ms | 207.596 ms |
| M7 | a dispatch that waits 5 s under a 2 s turn limit | no trap | yes | yes | yes | yes |
| M8 | a busy loop traps at the turn limit, the host goes on | yes | yes | yes | yes | yes |
| M9 | a trap ends the siblings and drops the open blob | yes | yes | yes | yes | yes |
| M10 | the host names the dispatch that trapped | yes |  | yes | yes | yes |
| M11 | 64 MiB holds for the sum of an instance's memory | yes |  | yes | yes | yes |
| M12 | hook p99 beside two busy plugins | <= 100 ms |  | 65.961 ms | 84.542 ms | **133.4 ms, missed** |
| M13 | call audio beside 1 s turns, frames dropped | 0 |  | 0.0 frames | 0.0 frames | 0.0 frames |
| M14 | a newer guest on an older host, and the reverse | yes | yes | yes | yes | yes |
| M15 | a task left behind is woken by a later dispatch | yes | yes | yes | yes | yes |
| M16 | HTTP and standard input through a stream | yes | yes | yes | yes | yes |
| M17 | runs under macOS's hardened runtime | yes |  | macOS only | macOS only | unclear, see below |
| M18 | stereo Opus encoded in the guest, of one core | <= 5 % |  | 3.161 % | 2.978 % | 3.951 % |

"Design" marks what the design depends on. Where a latency is measured in rounds, the value is the worst round's, and it decides. `results-<os>.json`, an artifact of the run, has the medians, the details, and how busy the machine was during each measurement.

## Exceptions

- **M12, macOS: 133 ms.** The epoch ticks late there: a 50 ms sleep takes 84 ms in the median and 127 ms at the 99th percentile, against 50 ms on Linux and Windows. A busy plugin gives its thread away only at a tick, so the third plugin waits for it. The machine was also loaded (load average 17 on 3 processors), so it is not known how much of it a real Mac shows. Untried: a higher quality of service for the ticker's thread.
- **M17, macOS: no answer.** A guest ran signed with the hardened runtime and upstream's entitlements alone. So did the control (`macos/writes-code.c`), a program the hardened runtime must stop: the runner has System Integrity Protection disabled. Two projects that embed Wasmtime report that a Mac with it enabled kills them at the first guest unless they are signed with `com.apple.security.cs.allow-unsigned-executable-memory`, because Wasmtime does not use `MAP_JIT`; `allow-jit` is not enough ([hipparchia](https://github.com/timrodenbroeker/hipparchia/pull/41), [Gasho](https://github.com/4rtofl/Gasho.Daemon/pull/382)). Plan with that entitlement, and check it on such a Mac.

## Choices that differ from the plan

- **`parallel-compilation` is on**, though the plan lists Wasmtime's features without it. On one core the cold compile (M2) missed its 2 s on all three systems: 3.1 s on Linux, 3.5 s on Windows, 3.4 s on macOS ([run 52371179460](https://github.com/drecchia/parlo/actions/runs/52371179460)). It adds less than 0.1 MB.
- **The turn clock also uses the task group hook.** A guest that waits inside a call never returns to the host, so the call hook alone would add its turns together.
- **Tokio's `global_queue_interval` is 1** for the plugins' threads, and a store's event loop is polled again at once when it only stepped aside (`eager.rs`). Without both, a hook waited two or three ticks behind busy plugins.
- **M18 counts processor time** of a thread that only the recorder uses, the host's part included.

## What to know before building on it

- A guest that yields in a loop starts a new turn each time, so the turn limit never stops it. This follows from Wasmtime's source; it was not measured.
- While a guest runs through a tick, nothing else in its own store does. Calls to one plugin wait for its longest turn; `next-frames` needs a queue for that long.
- An error returned by a task the host spawns in a store has no culprit. Such a task must not return one.
- A buffer on its way to a guest counts twice against the memory limit, once for each copy.

## Running it

```sh
cargo build --release --target wasm32-wasip2 -p spike-guest -p spike-guest-next -p spike-guest-opus
cargo build --release -p spike-baseline
cargo build --release -p spike-host
target/release/spike-host --json          # every measurement, about two and a half minutes
target/release/spike-host --only M6,M7    # some of them, as a table
```

It exits with an error when a measurement the design depends on fails.

| Folder | What |
|---|---|
| `wit/` | the plugin's world and three drafts; `wit-next/` is a later version of it |
| `guest/`, `guest-next/`, `guest-opus/` | the plugins that are measured |
| `host/` | the host; `src/runtime/` depends on nothing of the spike |
| `baseline/` | the host's dependencies without Wasmtime, for M1 |
