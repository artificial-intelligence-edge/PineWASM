# Performance measurements

## Cross-engine benchmark

The pinned run used four synthetic strategies: momentum, periodic, weighted, and
window. Each engine ran five 500-trial sweeps per workload on 4,096 generated daily
bars. All engines received the same data (seed 934), instrument settings, and
parameter sequence. The shared parameter sequence has its own seed.

| Engine | Build and execution route |
| --- | --- |
| PineWASM | 21.1.0, standalone WebAssembly |
| PineTS | 0.13.1, prepared JavaScript runtime from Pine source |
| PineForge | 1.10.0 at `59f98ba80e69a624f97ada11935e1bc973fd0e19`, C++ ports using its Pine source adapter |
| PyneCore | 6.12.1, Pyne ports using its local Python script runner |

PineForge v1.10.0 was the newest published engine release when these builds were pinned.
[PineForge v1.10.0 release](https://github.com/pineforge-4pass/pineforge-engine/releases/tag/v1.10.0)

PyneCore was the highest-star additional strategy runtime found when the baselines
were chosen. The star counts at that time were PineTS 934, PyneCore 263, and PineForge 205.
[PineTS](https://github.com/LuxAlgo/PineTS) · [PyneCore](https://github.com/PyneSys/pynecore) ·
[PineForge](https://github.com/pineforge-4pass/pineforge-engine)

Each worker starts with prepared code and immutable market data. Timings cover
fresh trial state, backtesting, and preparation of the common result from the engine's
plots, closed trades, and bar-close equity. Process startup, initial preparation,
worker transport, and correctness checks fall outside the timer. PineForge and
PyneCore use local ports, so the comparison measures their execution paths.

The correctness check compared nine metrics for each of the 40,000 timed trials
against the expected values for the same parameter sets.
All 160 full checks at the first and last parameter sets passed for numeric plots,
closed trades, bar-close equity, and the common metrics.

The table gives the median sum of worker time for one 500-trial sweep.

| Workload | PineWASM | PineTS | PineForge | PyneCore |
| --- | ---: | ---: | ---: | ---: |
| Momentum | 1.129 s | 14.213 s | 8.512 s | 20.399 s |
| Periodic | 0.706 s | 13.384 s | 10.857 s | 17.212 s |
| Weighted | 1.152 s | 15.167 s | 1.966 s | 26.614 s |
| Window | 0.935 s | 14.374 s | 4.359 s | 18.428 s |

For each workload, divide the baseline time by PineWASM's time in each paired repetition,
then take the median of the five ratios. The periodic workload gave the largest ratios
for all three baselines in this suite, **18.5× vs PineTS**, **15.4× vs PineForge**, and
**23.6× vs PyneCore**. The geometric means across the four workloads were **14.6×**,
**5.5×**, and **21.0×**, respectively.

These measurements describe one Apple M5 Max with 18 cores, macOS 26.6.2, Node.js
22.22.3, and CPython 3.12.0. The one-minute load average ranged from 10.9 to
26.4 at the start of each sweep. The figures apply to the tested prepared workloads.

## PineTS end-to-end replay

The replay includes worker startup and compilation. It used PineWASM 21.1.0 and
PineTS 0.13.1, with the shared parameter sequence and a pinned clock. It measured
**13.4× end to end** and **14.7× in summed worker time** across the four workloads.
The periodic workload measured **16.3× end to end**. All 20,000 metric checks and
80 endpoint checks passed.

PineTS's median elapsed time across the measured sweeps was 15.3 seconds.

The samples and the measured PineWASM 21.1.0 build behind the figures in this section are
not in this repository, so they cannot be checked here.

## Longer histories

The window and periodic workloads also ran on 65,536 bars with the same first 30 parameter
sets for each engine. All five window repetitions passed, yielding **14.5× vs PineTS**,
**4.5× vs PineForge**, and **17.1× vs PyneCore**. Three periodic parameter sets in each
repetition crossed PineWASM's 9,000-order retention window. The stored trade rows
gave different trade-derived metrics, so the periodic workload is excluded from
the long-history ratios. The full run includes those trials and a separate
check of the whole-run counts.

The samples and the measured PineWASM 21.1.0 build behind the figures in this section are
not in this repository, so they cannot be checked here.

## Generated-strategy replay

PineWASM measured a **7.2× geometric-mean speedup over PineForge v1.10.0** on
the 22 strategies whose closed trades and bar-close equity matched within tolerance.
Each strategy contributed the ratio of the median times from 20 prepared runs per
engine, following three warmups. The largest ratio was **29.5×** on
`007-bracket-tp-sl-oca-reduce-isolate-01`. The median times for that strategy were
26.1 ms for PineWASM and 769.6 ms for PineForge.

The replay used 100 strategy slots and a 53,929-bar feed.
PineForge completed all 100 slots, and PineWASM's standalone route completed 58.
The generated PineForge strategies use the native report interface. The [benchmark repository][benchmark-repo]
contains the raw samples, eligibility checks, and build and replay instructions.
[Pinned strategy assets](https://github.com/pineforge-4pass/pineforge-benchmarks-assets/tree/5759bf2813862886b0661df2f864381598039e4b)

## Reproduce the benchmarks

With Node.js 22 or newer and a clone of [pinewasm-benchmarks][benchmark-repo],
check out the revision used for this report and verify the saved measurements.

~~~sh
git clone https://github.com/artificial-intelligence-edge/pinewasm-benchmarks.git
cd pinewasm-benchmarks
git checkout --detach 61a0deef9237d2934cb012c372fc366317ad774f
node bench.mjs verify
~~~

The offline verifier checks the file hashes against the committed manifest, regenerates
the expected data, rechecks the stored results, and recomputes the timing ratios,
including 7.2× from the generated-strategy samples.

To rebuild the pinned engines and run the short check, use `node bench.mjs smoke`.
Use `node bench.mjs campaign` for the full four-engine run, `node bench.mjs pinets`
for the pinned-clock PineTS replay, or `node bench.mjs corpus` for the generated-strategy replay.
The [benchmark run guide](https://github.com/artificial-intelligence-edge/pinewasm-benchmarks/blob/61a0deef9237d2934cb012c372fc366317ad774f/results/current-engines-2026-11-07/README.md) lists the build prerequisites. Rebuilding builds the measured PineWASM 21.1.0 from source
revision `20d6304`, which is not in this public repository, so only `verify` runs
without a checkout that contains it. Pass that checkout with
`--pinewasm-source /path/to/PineWASM`.

## Check the published figures

[`benchmarks/claims/speed-claims-v1.json`](../benchmarks/claims/speed-claims-v1.json) stores the
cross-engine worker times in milliseconds, in paired repetition order, and the per-strategy
median times for the 22 matching generated strategies. It declares every speed figure on this
page and in the README, with how each one is derived and where it appears. From the repository
root, run:

```sh
cargo xtask benchmark-claims
```

`cargo xtask check` runs the same check. It recomputes the cross-engine ratios and geometric
means, every cell of the cross-engine table, the generated-strategy figures, and the name of the
workload with the largest ratios, and compares each with the printed text. Each figure outside the
table must also appear in an anchored phrase from the claims file that names its baseline or
meaning, so moving a figure to another baseline or rewording what it measures fails. Figures with
no samples in this repository, the PineTS replay and the longer-history ratios, must sit in a
section that says they cannot be checked here.

The check scans only this page and the top-level README. In those two files, including code
blocks and tables, it fails on an undeclared number written with one of these units: `×`,
`&times;`, `x` or `X` directly after the number, `-fold`, "times faster", "times slower", "times
quicker", "times as fast", "% faster", "% slower", "% quicker", `ns`, `µs`, `us`, `ms`, `sec`,
`min`, `minutes`, `s`, `seconds`, and the long forms of the sub-second units. Comma-grouped
numbers, emphasis between a number and its unit, and no-break spaces are recognized. It does not
detect spelled-out numbers, other units, or a table column whose unit appears only in its header,
other than the cross-engine table, which is compared in full. Plain counts, such as instruction
counts or byte sizes, are not speed figures and are not flagged.

The measured PineWASM 21.1.0 build is not in this repository. With full git history, the check
fails if its revision ever appears here, so that the claims are revised; a shallow clone cannot
show that, so this part needs full history. The offline verifier in the benchmark repository,
`node bench.mjs verify` above, remains the path that needs no Rust toolchain.

The check shows that the printed figures follow arithmetically from the stored samples. It cannot
show that the samples match the original measurement. A pinned digest of the samples catches an
accidental edit; it does not stop a deliberate edit that changes the samples, the digest, the
claims, and the text together. Counts and host details, such as the number of trials, the load
average, and the hardware description, are not checked.

CI runs these checks through the xtask test suite. The claims file can also declare one committed
subject-tier bundle; none is committed yet. CI clones without history, so for such a bundle the
checks that need its recorded revision (ancestry, source hashes at that revision, the derived
compiler version and the drift list) run only in a local checkout with full history.

## Local benchmark tooling

From the repository root, run either command for its usage:

```sh
cargo xtask benchmark-subject
cargo xtask benchmark
```

The [workloads](../benchmarks/workloads/) exercise arithmetic, history, state,
control flow, and collections with generated inputs. The
[subject manifest](../benchmarks/manifests/subject-tiers-v1.json) records
sampling, tolerances, and limitations for PineWASM-only measurements. It reports
cold process, cold runtime, compilation, cached execution, and incremental-bar
timings separately, plus artifact size and peak process memory. JavaScript/Wasm
binding, hosted AOT, and standalone AOT measurements are declared unimplemented
in that suite; another timing measurement is not a substitute.

Cross-engine measurements use the
[adapter-driven manifest](../benchmarks/manifests/node-indicators-v1.json).
Engine adapters are supplied through `PINEWASM_BENCHMARK_ADAPTER`, which must be
an absolute path outside this repository.

Keep generated data and reports in ignored `target/` directories. Record the
source revision, input data, settings, and host environment, and validate
outputs before comparing compilation, first use, or prepared execution.

[benchmark-repo]: https://github.com/artificial-intelligence-edge/pinewasm-benchmarks/tree/61a0deef9237d2934cb012c372fc366317ad774f
