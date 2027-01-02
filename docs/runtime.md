# Runtime

`pinewasm_vm` is a deterministic interpreter for validated CSIL
programs (see `docs/ir.md`). This document specifies the execution
model, the value and `na` semantics, resource limits, and error
reporting, and marks each semantic rule as **verified by test** (with
the test name) or **assumed** (implemented, but not pinned by a
dedicated test). Behavior claims are limited to what the repository's
tests pin.

## Bar-by-bar execution model

The unit of execution is one run of `main` per bar. The VM owns the bar
loop; the program never sees it:

```text
run(program, data, options):
    validate market data (equal-length OHLCV arrays,   # else MalformedMarketData
                          finite positive mintick)
    bars = min(data.bars, options.max_bars?)
    program_ring = program.history_ring()  # power of two; covers max_bars_back,
                                           # literal slot offsets, and window lengths
    ring[s] = min(program_ring,            # power of two; covers slot s's own
                  (max(depth[s], 1) + 1).next_power_of_two(),  # deepest read,
                  max(bars, 2).next_power_of_two())  # or every bar of the run and its ticks
    user_slots = [ [na; ring[s]] for each series slot s ]
    written    = [ false      for each series slot ]   # "ever stored", persists across bars
    plots      = [ [na; bars] for each plot slot ]
    for bar in 0..bars:
        if bar > 0:
            for each persistent (`var`) slot s:        # carry-forward
                user_slots[s][bar & (ring[s] - 1)] =
                    user_slots[s][(bar - 1) & (ring[s] - 1)]
                # carry-forward does NOT set written[s]
        for each non-persistent slot s:
            user_slots[s][bar & (ring[s] - 1)] = na    # clear recycled cell
        stack.clear()
        pc = 0
        budget = options.max_instructions_per_bar
        loop:
            if budget == 0: fail InstructionLimitExceeded
            budget -= 1             # WINDOW_MEAN charges length-1 more (costs `length` total)
            execute code[pc]        # reads/writes may touch user_slots/plots at `bar`
                                    # STORE_USER_SLOT_CURRENT also sets written[slot]
                                    # JUMP_IF_SLOT_WRITTEN branches on written[slot]
            if RETURN: break
        # writes made this bar stay in the bounded slot ring and plot vectors
    truncate each plot series to the bars actually executed
    return { plots, errors, bars_executed }
```

The first runtime error aborts the run: the error is recorded, the loop
stops, and plots contain data for the bars completed before the failure
(`bars_executed` reports how many). Within a bar, statements execute in
program order; a value stored by `STORE_USER_SLOT_CURRENT` earlier in
the bar is visible to an offset-0 read later in the same bar.

An order lends the contiguous tail of the operand stack to the broker decoder
and then drops the consumed values. The same stack allocation and any earlier
operands survive success or a broker error. Short stacks retain the original
consume-then-underflow behavior. This avoids allocating, copying, and reversing
an argument vector for each order; resource charges and instruction addresses
are unchanged. The `order_operands_*` and `order_operand_underflow_*` tests
in `crates/pinewasm_vm/src/tests.rs` pin these ownership and error rules.

**User-defined functions leave no runtime trace.** A `name(p1, p2) => …`
definition is a compile-time template: the semantic analyzer **inlines** a
fresh copy of the body at every call site (per-call-site
instantiation), binding each argument to a hidden temp slot. There is **no
call frame, no call stack, and no function opcode** — by the time the VM runs,
a call has become ordinary inlined statements, and each instantiation's `var`
slots, `ta.*` state, and hidden history/result slots are distinct runtime
slots like any other. See [`language-support.md`](language-support.md#functions-user-defined).

## Storage: user series slots and plot slots

- **User series slots.** Every assigned variable owns a fixed-size history
  ring, `user_slots[slot]`, indexed by `bar & (ring - 1)`. The power-of-two
  ring covers the deepest observable slot read: the effective
  `max_bars_back`, every literal user-slot offset, and every
  `WINDOW_MEAN` length minus one; or every bar of the run, when the run is
  shorter. Assignment writes the _current_ bar's cell
  only. Before each bar, the VM resets a non-persistent slot's recycled cell to
  `na`, so a skipped assignment cannot expose the value left by an older bar —
  **verified by tests** `slot_history_is_a_ring_not_one_cell_per_bar` and
  `non_var_declaration_still_resets_per_bar` (`crates/pinewasm_vm/src/tests.rs`).
- **Compiled slot history.** Emitted modules allocate each variable's ring
  from that variable's literal history reads, window requirements, and
  persistent carry. A dynamic offset reserves the program's `max_bars_back`.
  An unused inlined temporary therefore does not receive a full 5,000-bar
  buffer. Native differential checks cover dynamic offsets, persistent object
  graphs, and objects read through history after a body is split into pieces.
- **Persistent (`var`) slots and carry-forward.** Each slot's `SlotDef`
  carries a `persistent` flag. At the start of every bar after the first,
  a persistent slot's current cell starts as the previous bar's _final_
  value (which may itself be `na` if the slot has never been written);
  non-persistent slots keep starting as `na`. Within the bar, stores
  overwrite the carried value as usual — **verified by tests**
  `var_persists_without_reassignment` and
  `var_counter_increments_across_bars`.
- **Written flags and initialize-once.** The VM keeps one `written: bool`
  per slot, persisted across bars. It is set by `STORE_USER_SLOT_CURRENT`
  and **never** by carry-forward. `JUMP_IF_SLOT_WRITTEN` branches on it,
  which gives `var` initializers run-once semantics: the initializer
  expression is evaluated only the first time the declaration statement
  actually executes. A `var` declaration inside an `if` branch therefore
  initializes on the first bar the branch runs — exactly once — and cells
  for bars before that first initialization read as `na` — **verified by
  test** `conditional_var_initializes_once_on_first_execution`. The
  conditional-first-execution rule is an **assumed** design choice,
  pinned by that test.
  The whole initializer runs only on first initialization, including the
  statements the compiler hoists out of it: the body of a called helper,
  the branches of an `if` or `switch` expression, loops, and their hidden
  temporaries. Some ordinary-looking initializers hoist too: a chained
  method call binds its receiver (`var n = array.new_int(3).size()`), and
  `timeframe.change(...)` updates hidden state. These now run under the
  guard as well, with an unchanged value. The compiler wraps the hoisted
  statements in a guard keyed on a hidden `Bool` slot with the same
  persistence as the declared variable (`varip` for a `varip`
  declaration), so the guard is carried forward, snapshotted and rolled
  back exactly like the variable. An initializer that hoists nothing
  (`var x = 0`) gets no guard. The guard closes only when the hoisted
  statements complete, so an initializer that leaves through `continue` or
  `break` of an enclosing loop runs again on the next execution. Each tick
  after the first on an open realtime bar rolls back to the bar-start snapshot, so a `var` first
  initialized on an open realtime bar is initialized by each tick's
  execution and the committed bar holds one initialization, while a
  `varip` is initialized by one tick only. A `varip` initializer that
  changes ordinary `var` state runs on the first tick only; later ticks
  roll that state back, so a `varip` first initialized on an open realtime
  bar commits none of its initializer's effects on non-`varip` state.
  Exception: an initializer that contains a `plot`/`hline` handle call
  (`var p = plot(close)`, `var x = f(plot(close))`) gets no guard: its
  output, its arguments and every statement it hoists run on every bar,
  and only the variable's own store runs once — **verified by tests** in
  `crates/pinewasm_compiler/tests/var_initializer_runs_once.rs`
  (`var_initializer_helper_body_runs_once`,
  `var_first_initialized_on_a_realtime_bar_commits_one_initialization`,
  `varip_first_initialized_on_a_realtime_bar_runs_on_one_tick`,
  `varip_initializer_helper_var_state_is_rolled_back_by_later_ticks`,
  `var_plot_handle_with_hoisting_helper_keeps_per_bar_arguments`,
  `var_initializer_containing_a_plot_handle_stays_unguarded`,
  `var_initializer_that_continues_runs_again_until_it_completes`).
- **History of a local expression.** A computed expression such as
  `(close - open)[1]` uses a hidden slot. Its current value is stored on
  each execution. If a call or branch skips a bar, a later history read
  sees the latest value committed as of the requested bar. If a parameter
  was last set three bars ago, offsets 1, 2 and 3 can all return that value.
  A stored `na` is a value and supersedes earlier observations. The right
  side of `and` and `or` counts as skipped code too. Offsets
  before the first value retain the usual warm-up result.
  The carry policy leaves initialization and ordinary assignment unchanged.
  A `var` initializer still executes only once. The compiler warns with
  `W0004` when evaluation is conditional or occurs in a persistent initializer.
  See `compound_history_in_a_branch_carries_its_last_commit` in
  [the interpreter tests](../crates/pinewasm_vm/src/tests.rs).
- **Input-backed TA parameters are resolved before each run.** The VM
  resolves `RunOptions.inputs`, validates each integer against the builtin's
  range, and checks the selected history and TA sizes against its memory
  budget before cloning the program and allocating state. The caller's
  compiled program stays reusable. Wrong-kind overrides
  use the input default; valid integers outside the TA range fail with
  `InvalidTaLength`. Changing inputs during an existing realtime session
  requires starting a new session and replaying its history.

  Emitted WebAssembly and standalone WebAssembly modules read the same values from their input
  table before each `run`, reset all engine state, and meter the actual window
  sizes. A decimal parameter, such as a Supertrend factor or a Bollinger
  multiplier, can come from an `input.int`; the module converts the integer
  to a decimal, as the VM does. A foreign host's `prepare` precedes
  input-table population, so the
  artifact reserves capacity for the builtin's legal maximum (usually 100000)
  for input-backed windows. This can use more memory than the VM's exact
  allocation; existing artifact memory limits still apply. An eagerly
  rejected parameter returns status 12 before the first bar, also when only
  display code that the signal slice leaves out reads it.

  Integer parameters whose binding has `validate_on_call` (CSIL runtime
  ABI 4; [the IR reference](ir.md) lists when the compiler sets it) are
  checked when the call executes, whether the parameter is an input itself or
  calculated from inputs. A selected divisor of zero or an overflow is one more
  illegal value there. A native chart module
  that encounters an invalid length at such a call or at a dynamic
  highest/lowest call returns status 6 for interpreter replay. Replay
  reports the error on the failing bar with the preceding effects.
  Standalone WebAssembly reports an executed length failure as status 12,
  `Indicator failure: TA input length out of range`. A signal-only strategy
  slice can remove a call whose result does not contribute to its signals.
  An eliminated call produces no call-time length error in that slice. A
  `request.security` that shares the length still checks it when the request
  runs, and stops with status 14,
  `Indicator failure: request.security length is out of range`.

  A `ta.ema` length computed from inputs (`n + 1`, `n * 2`, an alias of one)
  is not an input-backed parameter. It is a run-time length
  (`EMA_SIMPLE_DYNAMIC`): the call evaluates it when it executes, checks
  1..=100000, and keeps one seed-then-recurse smoother for its call site, with
  no source history. The VM and standalone WebAssembly modules run it natively
  and agree bit for bit; a standalone module that runs the call reports a length
  outside the range with the same status 12, from the bar where the call ran, and
  starts the next request with fresh smoothers. A chart-tier WebAssembly module uses
  the VM fallback for it.
- **`ta.*` call-site state: one hidden slot per call site.** Every
  syntactic `ta.change(...)`/`ta.sma(...)` call site owns its own hidden,
  non-persistent slot (compiled exactly like the materialized-history slots
  above). When the site executes, the program stores the call's
  source into the slot's current-bar cell and computes the
  result from the slot's history. A `ta.mom` or `ta.roc` that a changing
  condition can skip uses such a slot too, and `ta.roc` a second one for the
  earlier value. The source slot of a skipped `ta.change`, `ta.mom` or
  `ta.roc` is persistent, as described below. `ta.sma` stores a float; `ta.change` keeps
  the source type (`STORE_USER_SLOT_CURRENT` +
  `READ_USER_SLOT`s for a fixed `ta.change` or `WINDOW_TA.CHANGE_DYNAMIC`
  for a changing offset, and `STORE_USER_SLOT_CURRENT` +
  `WINDOW_MEAN` for fixed `ta.sma` lengths or `WINDOW_MEAN_DYNAMIC` for
  runtime integer lengths). Variable-length `ta.highest` and `ta.lowest`
  similarly use `WINDOW_HIGHEST_DYNAMIC` and `WINDOW_LOWEST_DYNAMIC`. The
  dynamic opcodes check 1..=100000 when executed. `ta.change` reads
  the slot `length` bars earlier. Momentum and rate of change that run on
  every bar, with a length read on each bar, keep up to 100,001 values plus
  ring padding, missing ones included. A second evaluation on one bar
  replaces its value.
  The extrema, run-time SMA and WMA each read the site's own observation ring.
  These rings retain the newest present values through gaps. In the
  interpreter the ring holds the longest valid window or every bar of the run,
  whichever is less.
  A module normally reserves the longest valid window. Standalone WebAssembly
  with at least 250 full-sized windows reserves one cell per bar for each
  full-sized window when it prepares the run. A fixed-length SMA also
  reads an observation ring, sized for its length. Chart and standalone WebAssembly
  evaluate all of them natively. Run-time `ta.median`, `ta.mode` and
  `ta.range` use the hosted VM. Their present-value rings count toward
  both the live and rollback budgets alongside a shared scratch buffer.
  Variable-length `ta.pivothigh` and
  `ta.pivotlow` use `WINDOW_PIVOTHIGH_DYNAMIC` / `WINDOW_PIVOTLOW_DYNAMIC`:
  each execution uses its own widths (each 0..=100000) and records the source
  and bar if the value is present. Both forms choose the newest extreme from
  up to `leftbars + rightbars + 1` observations. Once that many chart bars
  have elapsed, the pivot confirms if the winner is exactly `rightbars`
  bars back. Missing values and skipped calls can widen the gap. Only the
  interpreter runs pivots with variable widths. Native and linked chart
  modules refuse such pivots in the chart's own code. In that case,
  `compile_program_to_wasm` emits the hosted wrapper. They accept them in a
  requested expression because the module's host
  [runs that expression](#requested-expressions-that-run-as-programs). Standalone
  modules refuse both, unless their [signal slice](aot.md) erases the pivot or the
  request.
  Two textually identical calls keep independent state — **verified by test**
  `ta_call_sites_keep_independent_state`. **Conditional-execution rule:**
  a call site inside an `if` branch stores nothing on bars where the branch
  does not execute. `ta.change`, `ta.mom` and `ta.roc` then follow the rule of
  a local history reference (see "History of a local expression" above): the earlier
  value is the last one the call stored as of `length` bars ago. If the call
  runs on bars 0 and 2, lengths 1 and 2 on bar 2 both compare with bar 0, and
  length 3 gives `na`. A stored `na` counts as a value. The same holds after
  `and` and `or`, in a `?:` arm and in a function that a branch calls
  (**verified by tests** in
  [`skipped_lags.rs`](../crates/pinewasm_compiler/tests/skipped_lags.rs)).
  A `ta.sma` records no
  observation on such a bar, so its window reaches back past the gap
  (**verified by test** `native_sma_in_a_branch_reaches_back_past_skipped_bars`,
  `crates/pinewasm_aot/tests/sma_expected_values.rs`). The compiler
  warns `W0004` at such sites (should be executed on every bar for
  consistent results). A call site inside a `var` initializer executes
  only once — one bar of state, result permanently `na` after the first
  bar — and warns `W0004` with run-once wording (**verified by test**
  `ta_call_in_var_initializer_warns_w0004`,
  `crates/pinewasm_semantics/src/tests.rs`). The `ta.sma` warning, and its
  warm-up after a skipped first bar, are **verified by test**
  `ta_sma_in_a_branch_warns_and_gap_bars_produce_na_windows`. Warm-up:
  `ta.change` is `na` for the first `length` bars, or `false` for a bool
  source
  (`ta_change_default_length_hand_computed`,
  `ta_change_length_two_hand_computed`); `ta.sma` is `na` until the
  site has recorded `length` present observations. An `na` source records
  none and leaves the mean unchanged, as pinned by
  `ta_sma_warm_up_and_values_hand_computed` and
  `ta_sma_ignores_na_source_values`.
- **The ta engine: VM-owned state, one entry per call site.** Every
  **engine-backed** stateful call site (`fixnan`, `math.sum`, and the
  `ta.*` batch from `ta.ema` through the oscillators, cumulative volume
  studies (including the variable-style `ta.obv` family, referenced as
  bare names), and pivots — see `docs/language-support.md`)
  owns one entry of `ta_state: Vec<TaState>`, allocated from the program's
  `ta_states` declaration table at run start (state ids are assigned by
  the compiler in syntactic order; the validator guarantees each id is
  used by at most one `CALL_TA` site). A mention of a variable such as
  `ta.obv` that can miss bars, or repeat within one, is not a site. All such
  mentions read one hidden series slot. One site ahead of the script's own
  code stores the variable in that slot on every bar.
  Unlike in the slot-based pair above,
  the state itself is in no hidden series slot: the VM keeps **ring buffers** for
  window functions (generally rescanned on every advance rather than kept as
  running aggregates, so float cancellation error never accumulates;
  metered as the window length — see the limits table) and **scalar
  state** for recursive/O(1) functions (`ta.ema`/`ta.rma` seed-then-
  recurse accumulators, `ta.cum`'s running total, `ta.crossover`'s
  previous operands, ...). Ring storage is planned and charged against the
  run's memory limit before allocation. A site that reads its length when it runs
  gets its window on its first call, charged as a literal of that length
  is. A window that a live tick rolls back and makes again is charged once
  (`memory_follows_the_real_length`,
  `a_window_made_again_on_every_tick_is_charged_once`). `ta.highest`, `ta.lowest`,
  `ta.highestbars`, and `ta.lowestbars` use a bounded monotonic candidate
  cache for lengths of at least 32. Its 24 indices fit inside the existing
  state allocation. For a bar offset or a fixed pivot, each value also needs
  a cell for its chart index, so fewer large windows can fit in a fixed memory
  budget. The cache keeps the strongest prefix and rescans the window if it
  expires after overflow. Smaller windows use an ordered scan.
  `f64::max`/`f64::min` leave the sign of a zero result to the target, so
  the engine fixes it, by two rules. **Window extrema never return
  `-0.0`:** a zero highest or lowest value is `+0.0`, whatever the signs of
  the zeros in the window (`ta.highest`, `ta.lowest`, and the folded
  extremes inside `ta.stoch`, `ta.wpr` and `ta.range`), for constant and
  for series lengths alike. This is not the
  IEEE 754 `minimum` of the window, which would be `-0.0` when a `-0.0` is
  present; it costs one comparison per bar instead of a second pass.
  **Once-per-bar maxima and minima follow IEEE 754-2019
  `maximumNumber`/`minimumNumber`** (`+0.0` is the larger zero, and a NaN
  operand yields the other operand): `ta.max`, `ta.min`,
  `ta.sar`, the `ta.vwap` bands, and `ta.tr` with the functions built on
  it. Either way the interpreter and compiled artifacts agree bit for bit.
  The existing
  window-length instruction charge remains a conservative per-call bound,
  including cache refills. Of equal extremes the newest gives the offset.
  Two textually identical calls keep independent state — **verified by
  test** `ta_engine_call_sites_keep_independent_state`
  (`crates/pinewasm_vm/src/tests.rs`).
  **Conditional-execution gaps freeze engine state.** A site's state
  advances **only when its `CALL_TA` instruction executes**. On bars
  where control flow skips the site, the state simply does not see that
  bar: windows and recursions resume over the bars the site actually
  executed on (**assumed**). For the functions that look at earlier values,
  this means:

  - `ta.cross`, `ta.crossover`, `ta.crossunder` and `timeframe.change` compare
    with the last run of the call, which is also what `[1]` reads there. The
    change from bar to bar inside `ta.rsi`, `ta.cmo`, `ta.tsi`, `ta.mfi`,
    `ta.obv` and the other running totals is taken the same way, and so are
    the earlier highs and lows of `ta.dmi` and `ta.sar`.
  - `ta.tr`, and the true range in `ta.atr`, `ta.kc`, `ta.supertrend` and
    `ta.dmi`, read the close of the previous chart bar. The averages and bands
    calculated from it advance on runs only.
  - `math.sum`, the moving averages (`ta.swma` included), `ta.rising`,
    `ta.falling`, the extrema, the pivots and the statistics use the values of
    the last runs. `ta.highestbars`, `ta.lowestbars` and the pivots measure
    the distance to a value in chart bars.
  - `ta.valuewhen` counts the runs in which its condition was true.
    `ta.barssince` counts the runs since then, not the chart bars.

  `ta.mom` and `ta.roc` use engine state only where no changing condition can
  skip them. In skipped code they read the history of a slot, as above. `W0004`
  warns at such sites exactly as for the slot-based functions, and a site
  inside a `var` initializer advances exactly once — **verified by tests**
  `ta_engine_state_freezes_when_its_branch_does_not_execute`
  (`crates/pinewasm_vm/src/tests.rs`) and
  `ta_engine_call_inside_a_branch_warns_w0004` /
  `ta_engine_call_in_var_initializer_warns_w0004`
  (`crates/pinewasm_semantics/src/tests.rs`).
  **Warm-up and seeding.** `math.sum`, `ta.bb`, `ta.bbw`, `ta.dev`, `ta.stdev`,
  `ta.variance`, `ta.wma`, `ta.median`, `ta.mode` and `ta.range` use the last
  `length` present source observations. They return `na` until that many exist. A missing source then
  retains the window and its established result. The call still pays for its
  full length. `ta.cci` uses the newest present observations for mean and
  deviation. Its numerator needs the current price, so a missing current price
  produces `na`. `ta.cog` weights the most recent present observations.
  `ta.correlation` counts complete pairs from the same bar. These last two
  functions hold their result through a gap.
  `ta.cmo` sums the last `length` gains and the last `length` losses of the
  change from the bar before. A change with a missing source on either side
  adds a zero gain and no loss, so the result can move on that bar.
  `ta.hma` advances both its source and intermediate windows only on a
  present price, so a held inner average never counts twice.
  `ta.stoch` and `ta.wpr` count present highs and present lows in two separate
  windows, and return `na` until both are full. A missing source of `ta.stoch`
  holds its last result. A missing close of `ta.wpr` gives `na` on that bar only.
  The money-flow sums in `ta.mfi` skip missing products. Direction
  still compares adjacent bars. `ta.rising` and `ta.falling` compare a
  present current value with the preceding `length` present values.
  A missing current value returns false. The windows of `ta.alma`, `ta.swma`,
  `ta.linreg`, `ta.percentile_linear_interpolation`,
  `ta.percentile_nearest_rank`, `ta.percentrank` and `ta.rci` need consecutive
  present values. `ta.mom` and `ta.roc` need only the two endpoints.
  Recursive functions (`ta.ema`,
  `ta.rma`, and their derivatives `ta.rsi`, `ta.atr`) seed with the mean
  of the first `length` **non-na** inputs — equal to the sma on the seed
  bar (**verified by tests** `ta_ema_seeds_with_sma_then_recurses`,
  `ta_rma_seeds_with_sma_then_uses_wilders_alpha`) — then recurse; an
  `na` input yields an `na` output that bar but does **not** reset the
  state (**assumed**, pinned by
  `ta_ema_na_input_yields_na_without_resetting_state`). Per-function
  formulas and na rules are specified in `docs/language-support.md`.
- **Plot slots.** Every top-level `plot(...)` call site owns one output vector
  with one cell per bar, initialized to `na`. `PLOT_F64` writes the current
  bar's cell. A conditional series can select `na` for bars that should not
  display a value — **verified by test** `if_else_branches_choose_plot`
  (`crates/pinewasm_vm/src/tests.rs`). Plot-family calls in a local block are
  rejected with `E0254` before execution.
- Builtin series (`open`, `high`, `low`, `close`, `volume`) read
  directly from the input `MarketData` arrays; `bar_index` is computed.
- **`mintick`.** `MarketData` carries the instrument's minimum price
  increment, `mintick: f64` (serde default 0.01 for hosts that omit it;
  the serde types in [`crates/pinewasm_vm/src/lib.rs`](../crates/pinewasm_vm/src/lib.rs)
  are the authoritative field definitions). It must be finite and
  positive — anything else is `MalformedMarketData` before bar 0
  (**verified by tests** `invalid_mintick_is_a_structured_error`,
  `market_data_mintick_defaults_via_serde`). `math.round_to_mintick(x)`
  rounds to the nearest multiple: `round(x / mintick) * mintick`
  (**verified by test** `math_round_to_mintick_default_and_custom`).

## History lookup rule

For any series read with offset `n`:

```text
target_index = bar - n
if target_index < 0: value = na
else:               value = series[target_index]
```

- Builtin reads before bar 0 are `na`; user-slot reads before bar 0 or
  of never-written cells are `na`. **Verified by test**
  `user_series_history` (offsets 2 into a user slot produce
  `[na, na, 2.0, 4.0]`) and `core_example_produces_na_2_minus1`
  (`close[1]` on bar 0).
- History of a persistent (`var`) slot reads the per-bar cells like any
  other slot — carry-forward materializes the carried value into each
  bar's cell, so `n[1]` sees the previous bar's final value (`na` on
  bar 0) — **verified by test** `history_of_a_persistent_var`
  (`[var n = 0][n := n + 1][plot(n[1])]` plots `[na, 1, 2, 3]`).
- `bar_index[n]` evaluates to `target_index` as an **int** — the bar
  index _of the referenced bar_, not the current one. `bar_index` itself
  is 0-based and typed `series int` — **verified by
  test** `builtin_series_and_bar_index` and
  `bar_index_is_int_and_supports_modulo` (which pins the int typing via
  exact `bar_index % 2 == 0` arithmetic).
- Offsets may be a non-negative integer **literal** (fixed at compile
  time) **or** a numeric `int`- or `float`-typed **expression** evaluated at
  run time (`close[n]`, `n` a variable or series). A nonnumeric offset, such as
  a string, is `E0210`. A dynamic offset is resolved against the slot's
  history each bar. A fraction rounds down, so `close[-0.5]` is `close[-1]`:
  a negative offset (future bar), an offset beyond the available history, or
  an `na` offset reads `na` (never a panic) — see
  `READ_BUILTIN_DYNAMIC`/`READ_USER_SLOT_DYNAMIC`
  in docs/ir.md. A non-negative dynamic offset greater than the most history
  of its series (10,000 bars for `open`, `high`, `low`, `close` and `time`, else
  5000) raises `HistoryBufferLimitExceeded`, and so does one on a live bar that is past the
  [history buffer](#max_bars_back-how-far-history-reaches). A dynamic offset
  within the limit but before bar 0 still reads `na`.
  **Verified by** `dynamic_history_offset_reads_the_correct_historical_bar`,
  `dynamic_history_offset_beyond_history_is_na`,
  `dynamic_history_offset_negative_is_na`, and
  `dynamic_history_offset_na_offset_is_na`.

## Time axis and market metadata

`MarketData` carries, besides OHLCV, a **time axis** and **symbol
metadata**:

- `time: Vec<i64>` — each bar's **open** time in epoch milliseconds. When
  omitted or empty it is **synthesized** as a deterministic daily sequence
  starting `2020-01-01T00:00:00Z` (epoch `1_577_836_800_000` ms) with one
  `86_400_000` ms step per bar. A supplied axis is validated: it must have
  one entry per bar and be **strictly increasing** (`MalformedMarketData`
  otherwise). On the first appended realtime bar, a synthetic historical axis
  is materialized before the host tick's `time` is appended; the tick must be
  later than the synthesized final history open, and its derived close time
  must fit in `i64`. — **verified**:
  `synthetic_time_axis_is_a_daily_sequence_from_2020`,
  `supplied_time_axis_is_used_verbatim`, `non_monotonic_time_axis_is_malformed`,
  `wrong_length_time_axis_is_malformed`,
  `overflowing_market_timestamps_are_structured_failures`.
- `timeframe: String` defaults to `"1D"`. In the absence of closing times,
  week and month units use the exchange calendar. A three-month bar
  starting in January on a continuous feed ends at local midnight on
  April 1. A fixed `"30D"` bar spans thirty days across February.
  A `1D` bar ends with the session of its trading day, and a single daytime
  session can shorten the final intraday bar. See
  `a_daily_bar_closes_with_its_session`,
  `a_monthly_chart_publishes_every_month_including_february`,
  `a_multi_month_chart_ends_on_the_exchange_calendar` and
  `time_close_tracks_the_timeframe_string`.
- `timeClose: Vec<i64>` — optional authoritative chart closing instants.
  These override calculated chart closes, must follow their own opens, and must
  not overlap the next supplied bar. `requestTimeClose: HashMap<String, Vec<i64>>`
  optionally supplies the requested bar's closing instant on each chart bar,
  keyed by a timeframe string such as `"1W"`. Equal closing instants identify
  one requested bucket; prices still aggregate from the chart's OHLCV.
  These lanes require complete bar alignment and chart `timeClose`; malformed
  selectors, duplicate timeframe identities, decreasing closes, and a new
  bucket beginning before the previous close are rejected before execution.
  Owned clock storage and lookup work count toward VM resource limits.
  Realtime updates to an existing bar retain its clock; appending a new bar
  with these lanes fails before feed mutation and requires rebuilding a
  complete snapshot. — **verified**:
  `security_authoritative_clocks_defer_missing_days_and_hide_incomplete_bars`,
  `authoritative_clocks_reject_incomplete_or_inconsistent_host_lanes`,
  `authoritative_clock_storage_is_budgeted_and_realtime_append_fails_closed`.
`requestBars: HashMap<String, RequestTimeframeBars>` optionally supplies a
complete same-symbol OHLCV history for a requested timeframe. Each feed uses
equal-length `time`, `timeClose`, `open`, `high`, `low`, `close`, and `volume`
arrays, ordered oldest first and spanning the full chart history. A timeframe
below the chart's is refused, except the one that the
[bar magnifier](#bar-magnifier) reads: those bars serve only the broker, can
cover a part of the chart, and do not prevent a realtime append. When present,
it supplies actual requested-bar values and history, including periods omitted
from a sparse chart feed; an equivalent `requestTimeClose` lane must agree with
its close times. These feeds are validated and included in VM memory accounting.
A chart-relative request (`""`, `timeframe.period`, a timeframe input that
selects `""`, or a
[worked-out timeframe](#symbols-and-timeframes-that-are-worked-out-in-the-run)
that is the chart's own) reads the chart's own bars and does not read either lane.
Realtime append requires rebuilding the complete snapshot. — **verified**:
`security_uses_complete_host_htf_bars_when_chart_history_is_sparse`.
- [`standardOhlc`](#actual-prices-for-orders) — optional actual prices of a
  Heikin Ashi chart's bars, for the orders of a strategy that sets
  `fill_orders_on_standard_ohlc`.
- [`requestFeeds`](#prices-selected-on-each-execution) — optional bars for
  named symbols, keyed by symbol and timeframe, for price requests whose
  symbol or timeframe can change during a run.
- `syminfo` — the symbol-metadata table; the defaults given here are PineWASM's own host defaults. Strings `ticker`, `currency`,
  `type` (serde `kind`), `timezone` (default `"UTC"`), plus the
  additions `basecurrency`, `description`, `country`, `industry`, `sector`,
  `root`, `prefix`, `volumetype`, `main_tickerid` (each default `""`), and
  `session` (default `"regular"`); and numerics `minmove` (default `1`),
  `pricescale` (default `100`), `pointvalue`/`mincontract` (default `1.0`).
  The strings `current_contract` and `cftc_code` are empty by default, which
  their accessors read as `na`.
  `mintick` lives on `MarketData`
  itself (it predates this struct). Each backs the same-named `syminfo.*`
  accessor as a per-run constant. The fundamentals / recommendations / target
  surface (`employees`, `shareholders`, `shares_outstanding_float`/`_total`,
  the `recommendations_*` and `target_price_*` families) are optional
  `Option<i64>`/`Option<f64>` fields — `na` by default, host value when
  supplied (see the fundamentals note below).

The time-axis **built-in variables** are all reads of the shared
`ReadBuiltin` opcode — no new CSIL was needed (the `BuiltinSeries` enum grew;
the int/float distinction is a single `BuiltinSeries::is_int()` source of
truth consulted by both the resolver and the validator):

| Variable                                                         | Type           | Value                                                       |
| ---------------------------------------------------------------- | -------------- | ----------------------------------------------------------- |
| `time`                                                           | `series int`   | bar open time (epoch ms)                                    |
| `time_close`                                                     | `series int`   | Supplied or calculated [chart close](#exchange-time-zones-and-sessions) |
| `timenow`                                                        | `series int`   | the [clock that the host supplies](#the-clock-that-timenow-reads), or else the last bar's _close_ time on every bar |
| `last_bar_index`                                                 | `series int`   | `bar_index` of the run's last bar (respects `max_bars`, in a request too) |
| `last_bar_time`                                                  | `series int`   | _open_ `time` of the run's last bar                         |
| `hl2` / `hlc3` / `ohlc4` / `hlcc4`                               | `series float` | derived OHLC averages (`hlcc4` double-weights close)        |
| `year`/`month`/`dayofmonth`/`dayofweek`/`hour`/`minute`/`second` | `series int`   | calendar fields of `time` in the exchange timezone          |

**Calendar math** uses Howard Hinnant's `civil_from_days` (proleptic
Gregorian, valid for all years) after shifting the epoch-ms value into the
exchange timezone by the offset in force **at that instant**. `dayofweek`
numbers days 1 = Sunday … 7 = Saturday, matching the
`dayofweek.*` constants — **verified**: `dayofweek_constants_have_v6_numbering`.

#### The clock that `timenow` reads

The VM never reads the system clock. That would make runs non-reproducible, and
reproducibility is a hard project constraint (cf. `math.random`). A host that wants the
current time supplies it, in epoch milliseconds. The same program, data, options and
ticks give the same result.

- **By default** `timenow` is the last bar's close time, the same value on every bar.
  On a live tick it is the close of the live bar, and `timenow[1]` is that close too.
  A variable keeps the value that `timenow` had when its bar ran.
  **Verified**: `time_builtins_over_a_crafted_5_bar_feed`.
- **`RunOptions::time_now`** (`timeNow` in JavaScript) sets the value on every bar of
  the run. It uses no extra memory. **Verified**: `run_clock_sets_timenow_on_every_bar`,
  `run_clock_changes_nothing_else`, `a_run_without_a_tick_clock_keeps_no_clocks`.
- **`Tick::time_now`** (also `timeNow`) sets the value on one live tick, for every time
  that the script runs on it. A bar that is over keeps the value of its last tick, so
  from the first supplied value on `timenow[1]` is the value of the bar before. For a
  bar of the history it is the run's clock, or the close of the history's last bar.
  For a live bar that was over before that first value it is the run's clock, or the
  close of that bar (*assumed*).
  **Verified**: `tick_clocks_move_timenow_and_closed_bars_keep_theirs`,
  `clock_survives_rollback_and_order_fills`.
- **A tick without a value** keeps the last one that a tick supplied (*assumed*). If no
  tick has supplied one, `timenow` follows `RunOptions::time_now`, or the default. The
  clock is not state of the script, so a rollback does not undo it. **Verified**:
  `tick_clock_follows_the_run_clock`, `live_bars_before_the_first_clock_keep_their_close`.
- **Any signed 64-bit integer is accepted**, also one that lies before the bar opens or
  is lower than the last (*assumed*). The clocks of devices get corrected. **Verified**:
  `a_tick_clock_may_go_back`.

Nothing else follows the clock: `time_close`, `last_bar_time`, `barstate.*`, sessions
and order fills stay as they are. Inside `request.security`, `timenow` is the chart's
value (see
[Requested expressions that run as programs](#requested-expressions-that-run-as-programs)).
Standalone WebAssembly modules take no clock and always use the default.

### Exchange time zones and sessions

A timezone, whether `syminfo.timezone` or a script's argument, is either a
fixed offset in the forms PineWASM reads (`"UTC"`, `"GMT"`,
`"UTC-5"`, `"GMT+0530"`, `"+05:30"`; hours to 14, minutes to 59) or an IANA
name (`"America/New_York"`, matched without regard to ASCII case). An IANA
zone follows every historical offset change and its current
daylight-saving rule, so `hour`, `dayofweek`, `str.format_time`,
`timestamp(timezone, ...)`, `time(timeframe, session, timezone)` and every
higher-timeframe bucket read the clock the exchange actually kept.

- **One implementation.** The `pinewasm_tz` crate (`no_std`, no
  allocation, no panics) reads TZif data (RFC 8536) and evaluates the POSIX
  rule in its footer. The interpreter, the compile-time folding of
  `timestamp`, and the emitted standalone runtime all call it.
- **One pinned release.** The rules are IANA Time Zone Database release
  **2026e** (`pinewasm_tz::TZDATA_VERSION`), embedded through the exactly
  pinned `jiff-tzdb =0.1.9` crate (Unlicense OR MIT; compiled by its
  publisher with `zic`, rearguard data, slim format), and reported by
  `version()` as `tzdataVersion`. A new release is a reviewed change of that
  pin, which a test keeps equal to the constant, and a compiler release; a
  lockfile refresh cannot change what a compiler version computes.
- **Cross-checked with a second reader.** `jiff` evaluates the same
  TZif bytes for every one of the 599 names at each transition and a second
  either side, and on a monthly grid from 1850 to 2100, with no difference
  (`offsets_match_jiff_on_the_bundled_tzif`). A one-time
  cross-check during development, against Python's `zoneinfo` reading a
  separately compiled system copy of 2026e, agreed on all 1,753,152 offsets
  sampled every six hours from 1990 to 2040 in 24 exchange zones.
- **Wall-clock readings.** `timestamp(timezone, ...)` reads its fields as
  the zone's wall clock. A reading that occurs twice (clocks going back) is
  the earlier instant; one that never occurs (clocks going forward) is read
  with the offset before the change, so 02:30 on a night New York skips to
  03:00 becomes 03:30 — the rules of `java.time.ZonedDateTime.of`, checked
  against `jiff`'s compatible disambiguation.
- **No guessing.** A name that is neither form is refused: market data
  naming one fails `MarketData::validate` (`MalformedMarketData`), and a
  script naming one stops the run (`Unsupported`).
`syminfo.session_hours` declares the hours a symbol trades as a
session specification on the exchange's clock (`"24x7"`, `"0930-1600"`,
`"1700-1600:1234567"`). The digits after the colon are the weekdays it trades,
`1` for Sunday to `7` for Saturday. A session that opens the evening before
trades on the day on which it ends, so `"1700-1600:23456"` runs from Sunday
17:00 to Friday 16:00. A session without them trades all seven days,
so an exchange that closes at the weekend needs `"0930-1600:23456"`.

For a single daytime period the host can set the first weekday separately.
For example, `"1;1000-1500"` starts weeks on Sunday and still trades every
day. In `"1;1000-1500:12345"` the last trading day is Thursday. The first
weekday must be in the trading mask. Without a prefix, the first day after
the longest weekly break starts the week, and Monday when every day trades.
So `1000-1500:12345` starts its weeks on Sunday. A host whose data feed
starts them on Monday writes `2;1000-1500:12345`. A first day at the end
(`1000-1500:12345;1`) is refused.

One dated change of weekdays is supported when the hours stay the same.
For example, `"1;1000-1500:12345#20260105/2;1000-1500:23456"` switches from
Sunday to Monday weeks on January 5, 2026. A midweek date takes effect on
the next occurrence of the new first weekday. The previous week can be
short. Both schedules require an explicit first weekday. The prefix and
dated change apply only to host metadata. A Pine session argument to
`time()` or `time_close()` keeps its usual grammar.

Where a higher-timeframe bucket starts depends on the
session: intraday buckets start at the session's
open, and a session that opens the evening before belongs to the next day. Until
the bucket start is settled for each case, `time(timeframe)`,
`timeframe.change`, `request.security` and `ta.pivot_point_levels` group bars
only where the session leaves no doubt. The same rules apply to
`ta.vwap(source)` and `ta.vwap(source, stdev_mult=...)` through their
implicit `timeframe.change("1D")` anchor, and to the variable `ta.vwap`, which
starts again each day. The variable needs the day on every bar, also where the
script reads it only on [some bars](language-support.md#the-vwap-variable). Where the
day is not settled, a script that uses one of these stops with a message that names `time("1D")`. A standalone module that needs
the day advertises `timeframe`, `timezone` and `session_hours` in its
required fields. A user-supplied anchor can use its own reset rule.

| Buckets | Grouped when | Otherwise |
| --- | --- | --- |
| A chart-relative `request.security` (`""`, `timeframe.period`, a timeframe input that selects `""`, or a [worked-out timeframe](#symbols-and-timeframes-that-are-worked-out-in-the-run) that is the chart's own) | always: each bar is its own bucket, on every chart timeframe, and a host's `requestBars` or `requestTimeClose` for the chart's timeframe is not read | — |
| Same-symbol `request.security` with an explicit timeframe equal to the chart's | each chart bar is its own bucket unless the host supplies `requestBars` or `requestTimeClose` for that timeframe | — |
| Any other fixed timeframe no longer than the chart's | always, on that timeframe's own grid | — |
| The chart's own calendar (`W` on a `1W` chart, `3M` on a `3M` chart) | always: each bar is grouped by the trading day, else by the date of its last session, or of its last millisecond when closes are supplied (**The day of a bar in weeks and months**, below). A calendar request on any other chart, a `7D` or `30D` one included, follows the rows below | — |
| Under a day (`60`, `240`) | the session is `24x7`, or none is declared and the exchange keeps UTC, and the exchange's clock does not change during the bars | refused, unless the next row applies |
| Under a day, when the session is one period within one local day (`0930-1600:23456`) | every bar opens inside the session, on one of its weekdays, and the exchange's clock does not change between the open and the close of a day with bars | refused, naming the first bar outside the session, or the clock |
| One day | the session is `24x7`, or none is declared and the exchange keeps UTC, or the session opens and closes within one local day, or the host supplies a `tradingDay` lane (which then groups the days) | refused |
| Several days (`2D`) | the session is `24x7`, or none is declared and the exchange keeps UTC | refused |
| Weeks, months | as for one day | refused |

A zone that has only ever kept one offset (`"Etc/UTC"`, a lower-case
`"utc"`) is that fixed offset. A host that supplies the requested
timeframe's own bars (`requestBars`, `requestTimeClose`) settles that
timeframe for `request.security` whatever the session. On the chart,
`ta.pivot_point_levels` works on the chart's own bars, and with a
`tradingDay` lane its daily anchor follows the lane. In a request it works on
the requested bars. A refusal stops the run when the grouping first executes
(`Unsupported`, naming the timeframe and the session). Grouped buckets walk from local midnight on the
exchange's clock, daylight-saving changes included, except the ones described
next.

**Intraday buckets of a day session.** With the session `0930-1600`, the `60`
buckets open at 09:30, 10:30, ... and the last one, from 15:30, closes at 16:00.
The open is read on the clock of the bar's own date. A bucket opens there also
when its first bars are missing, and `time(timeframe)` returns that open. For a
timeframe above the chart's, `time_close(timeframe)` returns the bucket's close,
which is never later than the session's. A width of the whole session or more
gives one bucket a day.

**Daily chart closes.** A supplied `timeClose` takes precedence. Otherwise, a `1D`
bar ends with the session of its trading day. With `0930-1600:23456`, `time_close`,
`time_close("")` and `time_close("1D")` give 16:00 on that day, and so does a
`request.security` of `time_close` that is chart-relative or names `"1D"`. `timenow`
is the last bar's close unless the host supplies a
[clock](#the-clock-that-timenow-reads). A request for a longer timeframe, such as
`request.security(syminfo.tickerid, "1W", time_close)`, still needs a
[supplied close](#requested-expressions-that-run-as-programs).
A bar stamped at the session's open, at local midnight or at 00:00 UTC closes at the
same instant. The close is read on the exchange's clock, also when that clock changes
during the session.

The next points are **assumed**, because the Pine reference does not settle them:

- A day of several periods, such as `0900-1130,1230-1500`, ends with the last one.
- When the evening before opens the trading day, as in `1700-1600:23456` or
  `2100-2300,0900-1500:23456`, the bar ends on the date on which that day ends. The
  evening of a closed day opens the next trading day. So a bar from Friday at 21:00
  ends on Monday at 15:00, and the bar after it opens on Monday evening.
- Any other bar on a weekday that the session leaves out ends at the usual time on its
  own date. So with `1700-1700:23456`, on a chart whose bars start at midnight, a
  separate Sunday bar ends on Sunday at 17:00, before Monday's bar opens.
- A close that the clock reads twice is the first one.
- A close never comes after the next open, neither the one that the session gives nor
  that of the next bar in the feed. So a Friday evening bar ends on Saturday evening when
  the feed has a bar of its own from then on. A stamp of 00:00 UTC names a date and not
  an open, so there the close can come after the next stamp: with `0400-2000` in New
  York, a bar closes at 20:00, and in winter the next stamp is 19:00.

A `1D` bar keeps 24 hours around the clock (`24x7` or `0000-0000`, with or without
weekdays), without a declared session, and when the session's end is not after its
stamp. It also does so when the last of several periods crosses midnight, as in
`0900-1500,2100-0230`, because the list does not tell on which date the day ends. A
`2D` or `30D` bar keeps its full width, and a bar of a tick chart keeps its nominal
24 hours (`a_tick_bar_does_not_end_with_the_session`). PineWASM does not know holidays and early
closes: without a `timeClose`, 3 July 2024 ends at 16:00 in New York, although the
market closed at 13:00. A supplied `tradingDay` does not move the close either. Send
`timeClose` when a holiday or an early close does. — **verified**: `a_daily_bar_ends_with_its_session`,
`every_daily_bar_ends_at_the_close_on_the_exchanges_clock` and
`a_daily_bar_on_a_closed_day_ends_on_its_own_date` in
`crates/pinewasm_tz/src/tests.rs`, and `crates/pinewasm_vm/src/tests/daily_closes.rs`.

**Intraday chart closes.** A supplied `timeClose` takes precedence. Otherwise,
on a `60` chart in the same session, `time_close`, `time_close("")` and
`time_close("60")` all return 16:00 for the bar from 15:30. Ordinary chart
bars keep their full width. Clipping requires a single daytime session with
a settled clock and a bar opening inside it. A bar outside those hours keeps
its nominal close. A host can supply a different close on an early-closing day.

`timeframe_bars_back` steps through the session's buckets, empty ones included,
and from one trading day to the next. PineWASM knows the hours and weekdays of a
session, not its holidays and early closes. Between the feed's first and last bar
it takes a weekday without bars for a holiday and steps over it; before and after
them it counts every weekday of the session, so a live run can name a holiday as
the next trading day where a later run does not. An early close looks like an
afternoon without trades, whose buckets count. So the last bucket of such a day
keeps its usual close, and an offset also steps through the hours after it: New
York closed at 13:00 on 3 July 2024, and on a 5-minute chart, on the first bar of
5 July, `time("60", timeframe_bars_back = 1)` is 15:30 on 3 July. Counted from
the real close, it would be 12:30. On a 60-minute chart the offset counts the chart's
own bars, which gives 12:30. An offset from or
onto a day whose clock changes inside the session, or reads its open twice, is
refused.

**Chart bars past the end of the feed.** A negative `bars_back` can name a
chart bar beyond the last supplied bar. PineWASM projects from the last
supplied open and then finds the bucket that contains the projected bar.

- Daily charts advance on the session's weekdays. Weekly and monthly charts
  advance on the exchange calendar. The projected bars keep to the clock of the last
  stamp: 00:00 UTC stays 00:00 UTC when the exchange's clock changes, and any other
  stamp keeps its local time. Where 00:00 UTC is local midnight, as in London's
  winter, or the time at which the session opens, it counts as a local time.
- Intraday bars on a regular single daytime session continue from one
  trading session to the next. On a 30-minute chart with `0930-1600:23456`
  ending Friday at 15:30, `time("D", bars_back = -1)` gives Monday at 09:30.
  For the chart's own timeframe, bars outside the session, a last bar off
  the grid or a clock change inside a projected session can cause the
  projection to use fixed steps instead.
- A higher intraday timeframe on a day session uses the session bucket
  containing the projected chart bar. Only bars of that session count after
  the end of the feed. An auction bar outside the session does not change
  this projection. The call is refused when a clock change makes the
  projected session ambiguous. A shift to a different day using
  `timeframe_bars_back` still needs the observed sessions on the feed.
- Around the clock, intraday grids restart at exchange midnight, including
  after a short final bar. On an incomplete first day an enclosing bucket
  keeps its first observed open while the projected bar still belongs to it.
  A new bucket begins with the first projected bar in it.

**Offsets of a higher timeframe.** The chart offset applies first.
`timeframe_bars_back` then steps through the selected timeframe. For one day,
calendar weeks and calendar months it follows the observed buckets, skipping
empty ones in both directions. The first observed open of a partial week
or month is retained. In a single daytime session, a missing weekday
between two observed sessions counts as a holiday. A completed week or
month can therefore close on Thursday when the final Friday had no bars.

Outside the data the calendar and the session's weekday mask supply
estimates. Multiweek blocks restart with the first week on the corresponding
shifted calendar each year. A projected day on a continuous
feed ends at the next local midnight. Fixed multi-day widths and the offsets
of an overnight session keep nominal stepping. On a chart of a day or more, a split session such as
`0900-1130,1230-1500:23456` follows its weekdays like a single one. On an intraday
chart of one, bars past the end of the feed run on through its breaks and
nights. Future holidays, early closes, arbitrary timestamps, missing trades
and irregular grids cannot be inferred. A host should provide actual
`tradingDay` values when its chart bars have special dates, and actual `timeClose`
values when they have special closes.

See `day_week_and_month_offsets_follow_observed_trading_days`,
`a_projected_bar_uses_the_same_bucket_as_a_longer_feed`,
`a_projected_june_month_stays_in_the_same_quarter` and
`projected_bars_handle_short_last_bars_and_clock_changes` in
`crates/pinewasm_vm/src/tests/day_session_buckets.rs`.

**The day of a bar in weeks and months.** A host's `tradingDay` settles it. Without
one, a bar has the date on which it closes, minus one millisecond, on the
exchange's clock. A `1D` bar without a supplied `timeClose` counts as 24 hours long
here: nothing trades between the end of its session and the next one. A weekly or monthly bar without a supplied `timeClose` ends with
the last session of its period and has the date of that session. For example, the
June 2024 New York bar opens on Monday June 3. On a weekday 09:30–16:00 session, it
closes Friday June 28 at 16:00. An overnight session has the date on which it ends:
a weekly bar of `1700-1600:23456` opens on Sunday at 17:00 and closes on Friday
at 16:00.

Around the clock, or when no session is declared, the bar ends where the next one
opens: at the same time of day on the first date of the next period, on the clock
of its own stamp. It has the date before that one. So a monthly bar stamped
00:00 UTC ends at 00:00 UTC and stays in its own month and quarter, in Tokyo as in
New York. Without a session, a bar that opens at 17:00 or later on the exchange's
clock counts as the next day's, as in foreign exchange and futures.

A weekly bar starts on Monday, or on the first day of the session's own week:
with `1000-1500:12345`, on Sunday. Where every day trades, a bar that opens on a
Saturday or a Sunday starts its week there. A bar of several weeks that starts one
of the blocks of a week timeframe ends with that block, which is short at the end of
a year. One that starts with another week lasts its full weeks. A single bar cannot
show that it starts late, inside its period, as the first bar of a new listing can.
It is taken for the start of a period, and can close after the next bar opens; a
`timeClose` or a `tradingDay` avoids that. Projected bars use
the same calendar. A fixed `30D` bar always lasts thirty full days (**verified**:
`a_calendar_bar_ends_with_the_last_session_of_its_period` and
`every_calendar_bar_closes_between_its_open_and_the_next_one` in
`crates/pinewasm_tz/src/tests.rs`, and
`weekly_and_monthly_bars_are_grouped_by_their_last_date_in_every_zone` in
`crates/pinewasm_vm/src/tests/day_session_buckets.rs`).

In months, a daily bar has the day that it covers instead, when the session opens
and closes within one local day. So the last day of a month stays in it. A stamp of
00:00 UTC is that day's date, unless the session opens at that moment. Any other
stamp is an instant, and the bar covers the
first day that has not ended by then, whether it is stamped at local midnight or at
the session's open. A day ends with the last period that the session lists, so a
bar stamped in the evening of `2100-2300,0900-1500` covers the next day. A Friday
evening covers Saturday, also where the trading day is Monday's (**verified**:
`a_month_holds_its_last_day_for_every_stamp`). This date is for months only: the
`time_close` of that Friday evening's bar is on Monday.

Weeks hold the bars that close in them. So with weeks from Monday, a daily Sunday
bar stamped at the session's open, whose 24 hours end on Monday, starts the week of
that Monday (**verified**: `a_week_holds_the_bars_that_close_in_it`). With a
first-day prefix, a daily bar without a supplied close is instead dated by the day
that it covers. A host trading date takes precedence in both cases. A
Sunday-to-Thursday session such as `1000-1500:12345` starts its week on Sunday.

Around the clock on all days (`24x7`) a daily bar is dated by its close in months too. Stamped at
00:00 UTC on an exchange east of Greenwich, or at local midnight on the day that the
clock goes forward, a month's last day belongs to the next month. A `tradingDay`
avoids that.

**Size and host requirements.** The embedded database (TZif data, a name table
and the reader) rides in the interpreter and so in the JavaScript package:
measured on the release build, the embedded database adds 464,761 bytes
(+4.8%) to `pinewasm_bg.wasm`, reaching 10,120,293 bytes, or 145,076 bytes
(+4.4%) gzipped, reaching 3,462,227 bytes. A standalone module that can group bars
carries only the exchange time zones that charting hosts offer, about 61 KB, and
any other module none (`docs/aot.md`). An IANA exchange or argument
follows its own clock rather than UTC, `timestamp` with an IANA zone folds to the right
instant at compile time, and a feed on a non-UTC exchange must declare its
session for higher-timeframe buckets. Hosts must send a timezone PineWASM
knows and, for those buckets, `session_hours`.

The top-level **function** forms are all implemented. `timestamp(...)` and
the calendar functions `year(t)`/`hour(t)`/… decompose an arbitrary epoch-ms
`time` (verified). The re-bucketing forms
`time(timeframe, session, timezone, bars_back, timeframe_bars_back)` and
`time_close(timeframe, session, timezone, bars_back, timeframe_bars_back)` return
the enclosing timeframe bucket's OPEN (`time`) or CLOSE (`time_close`) epoch-ms
time — modeled via the same RESAMPLE machinery as `request.security`, plus
runtime session filtering. The chart feed is resampled to `timeframe`
(memoized once per run per timeframe, then extended by each realtime-appended
bar; see the realtime notes below), `bars_back` first shifts the chart bar,
and `timeframe_bars_back` shifts the selected higher-timeframe bucket (through
the session's buckets, for an intraday timeframe on a day session). The
`timeframe`, `session` and `timezone` arguments can be runtime strings.
Malformed session text returns `na`. A malformed timeframe selected by a
script stops the call with `Unsupported`. The same rule applies to
`request.security`, `timeframe.change` and `timeframe.in_seconds`. Known
malformed literals and folded constants give `E0242` in `request.security`
or `E0219` in the time functions. Input values are checked when the call runs,
so a valid override can replace an invalid default. For four hours use
`"240"`, the number of minutes. The host's chart metadata keeps its own
nominal defaults. Supply a valid chart timeframe. If a time function receives
the exact same malformed text as the host's chart period, it can retain the
chart fallback because both arguments arrive as the same string.
Recompile cached programs from source after upgrading.
An older compiler can have replaced an unknown literal with daily seconds.
Session strings support `24x7`,
comma-separated `HHMM-HHMM[:days]` windows, overnight spans, and fixed-offset
or IANA timezones (read at the bucket's open; the close is converted back by
the zone's own rules); `time()` returns `na` outside the active session, while
`time_close()` clips the close to the active session boundary when a bucket
extends past it. A higher calendar week or month ends with its final
trading session, or at the next period's midnight on a continuous feed.
The closes that a host supplies in `requestTimeClose` or `requestBars` belong to
requests, and `time_close(timeframe)` does not read them. So on an intraday chart it
does not know that a day closed early. A request does:
`request.security(syminfo.tickerid, "1D", time_close, lookahead = barmerge.lookahead_on)`
returns the supplied close
(`a_request_reads_the_early_close_that_time_close_does_not_know`,
`the_closes_of_requested_bars_do_not_move_time_close`).
The calendar and data requirements above apply. The chart's own timeframe
uses supplied closes or the same calendar and session rules as `time_close`. **Verified:** `time_function_daily_returns_each_bar_enclosing_bucket_open`,
`time_close_function_is_bucket_open_plus_one_day`,
`time_function_weekly_buckets_share_one_open_time`,
`time_function_dynamic_timeframe_runs_at_runtime`,
`time_functions_apply_chart_timeframe_offsets`,
`time_functions_filter_regular_session_and_clip_close`,
`time_functions_interpret_session_timezone`,
`time_functions_return_na_for_invalid_dynamic_session`.

### Context accessors: `timeframe.*` / `syminfo.*` / `session.*`

These are more `ReadBuiltin` reads — no new opcode. `BuiltinSeries` gained a
third type partition, `is_string()`, alongside `is_int()`/`is_bool()`, so the
resolver and the CSIL validator agree on the string-typed accessors from one
source of truth. All are **per-run constants** (the same value on every bar)
except the `session.is*` flags, which follow the trading day and its sessions.

- **`timeframe.*`** derive from `MarketData::timeframe` (default `"1D"`):
  `period`/`main_period` (string, the tf itself), `multiplier` (int, the
  numeric part), and the unit predicates `isdaily`/`isweekly`/`ismonthly`/
  `isdwm`/`isintraday`/`isminutes`/`isseconds`/`isticks` (bool). Tick
  charts use `T`, `1T`, `10T`, `100T` or `1000T`. They are intraday and
  have no minute or second unit. Classification does not add tick resampling
  or real tick closing times. Supply the host opening and closing lanes for
  observed times. The functions `timeframe.in_seconds(tf)`
  (`pine_timeframe_in_seconds`: `timeframe_in_seconds`, except that a month is
  2,628,003 seconds, `PINE_MONTH_SECONDS`, for every month count, while
  request comparisons use a 30-day month) and `timeframe.from_seconds(seconds)` are
  `CALL_PURE` builtins. `timeframe.from_seconds` gives the shortest chart timeframe at least
  `seconds` long: 1, 5, 10, 15 or 30 seconds (`"5S"`), whole minutes under a day
  (`"1"` for 31 seconds, up to `"1440"`), a whole number of 2,628,003-second
  months under a year as `"<n>M"`, a whole number of weeks as `"<n>W"`,
  any other length of a day or more as whole days (`"8D"`), and `"12M"` from 365
  days; zero and negative lengths give `"1S"` and `na` gives `"0D"` (**verified**
  by `from_seconds_rounds_up_to_a_chart_timeframe`).
  `timeframe.change(tf)` returns `false` the first time a call site executes.
  The daily start of the variable `ta.vwap` follows the same buckets, but the
  first bar counts as a start.
  The compiler records whether the call has run and the opening time
  returned by `time(tf)`. On later calls a different opening time marks a
  new bucket. Each call site has its own history, even if a condition
  delays the first call. Grouping follows `time(tf)` and `request.security`.
  The rules for calendar and fixed widths differ. For example,
  calendar months and multiples of them start on the first trading day of
  the month and weeks on Monday (see "The day of a bar in weeks and months"
  above), multi-week blocks restart at the year's first Monday, a fixed width
  under a day walks from local midnight, or from the open of a day session, and a
  width of a day or more walks from the first bar's local midnight. A
  timeframe shorter than the chart's makes `time` `na`. After the first
  call, a missing previous opening time counts as a change. The chart's own
  timeframe gives each bar its own bucket. A literal or
  `const` `tf` is passed to `time` as a literal; any other is evaluated on
  every execution. Bucketing by `floor(time_ms / (tf_seconds × 1000))` is not used
  for this call.
  With no argument, `timeframe.in_seconds()` measures the chart timeframe, or
  inside a request the requested one. An empty string, or one of spaces alone,
  measures the same timeframe (**assumed**, from the meaning that `time("")`
  has: `an_empty_timeframe_in_seconds_is_the_charts`,
  `an_empty_timeframe_in_seconds_is_the_requested_one_in_a_request`). So
  `timeframe.in_seconds(input.timeframe(""))` is the length of the chart
  timeframe until the user selects another one. A string declared as
  `string s = na` is empty text, so it measures the chart timeframe too. Any
  other missing string gives `na`. A constant empty string that the
  compiler works out, such as a literal, is compiled as the omitted argument, so
  its result is `simple int`. The compiler does not work out the value of a
  `switch` or an `if`. When all its parts are constants, the length keeps the
  type `const int`, also when the string turns out empty and the run gives the
  length of the chart timeframe
  (`the_length_of_a_constant_that_is_not_folded_stays_const`).
- **`timestamp(...)`** interprets numeric calendar fields on the exchange
  clock by default. On a New York feed, `timestamp(2024, 1, 1)` is midnight
  there, or 05:00 UTC. Without a host timezone the exchange clock is UTC.
  The value is a `simple int` for run-constant fields and a `series int`
  for series fields. A leading timezone string selects a fixed offset or
  an IANA zone. A repeated local reading selects the earlier instant.
  A skipped reading uses the offset before the change. Unknown zones
  stop the run. Missing fields and calendar arithmetic overflow yield
  `na`. Omitted hours, minutes and seconds default to zero.
  The result is a UNIX timestamp in milliseconds. A constant
  explicit zone with constant fields can be folded for an input default.
- **`timestamp(dateString)`** parses constant text at compile time, so it
  can supply the default for `input.time`. Constant text that the compiler
  does not fold is parsed during the run and gives a `const int` that an input
  default cannot use. For other strings the result is a `series int`, and the
  text follows other rules (see below). Parsing uses UTC for a missing zone and midnight
  for a missing clock. Neither default depends on the chart, unlike the
  numeric form above.
  Accepted constant forms include `2024-01-01`, `2024-01-01 09:30`,
  `2024-01-01T09:30:00Z`, `2024-01-01 09:30 +0530`, `2024-01`,
  `1 Jan 2024 09:30 America/New_York` and `Mon, 1 Jan 2024 09:30 +0000`.
  In the ISO 8601 form, `T` or one space separates the date and the clock.
  The seconds are optional. The zone is `Z`, `+05:30`, `+0530` or `+05`, directly
  after the clock or after one space. `UTC`, `GMT` and offsets such as `GMT+3`
  need the space. Months and days can have one digit, as in `2024-1-1`, and so
  can an hour after a space, as in `2024-01-01 9:30`. Other clock fields and the
  hours of a plain offset have two. `2024-01` is the first day of that month. It
  needs two digits for the month and takes no clock.
  The weekday form needs a clock and a numeric offset without a colon, and the
  name must match the local calendar date.
  After a month name, a year from 0 to 49 means 2000 to 2049 and one from 50 to
  99 means 1950 to 1999, so `1 Jan 24` and `1 Jan 0024` are in 2024. Every other
  year up to 275760 is read as it is written. The other forms need four digits,
  so the year 24 is `0024-01-01`. A sign is refused.
  Fractional seconds are not supported.
  Invalid calendar dates in text known to the compiler produce `E0204`. A
  missing string gives `na`. A string declared as `string s = na` is empty
  text, which is not a date.

  Text that is not one constant, such as an input, a choice between two
  literals or a field of an object, follows its own rules. A variable or
  parameter that holds one constant text follows the rules for constants, also
  where it is declared `simple` or `series`.
  - A year is read as it is written, with an optional sign: `1 Jan 24` and
    `24-01-01` are in the year 24.
  - An ISO date needs `T` before its clock, as in `2024-01-01T09:30`. The month,
    the day, the minutes and the seconds can be left out, and a fraction of a
    second can follow the seconds. Months, days and clock fields have one or two
    digits. `Z`, `+05:30`, `+0530` or `+05` can follow the clock directly.
  - A date with a month name has single spaces: `1 Jan 2024`, `1 January 2024` or
    `Jan 1 2024`, then an optional clock such as `09:30`, then an optional `Z`,
    `+0530` or offset such as `GMT+3`. Names such as `America/New_York` and
    weekdays are not read.
  - Text that is not a date in these forms gives `na`, and the run goes on. So
    `2024-01-01 09:30` from an input is `na`. Only an offset from UTC or GMT
    that does not exist, such as `GMT+19`, stops the run with `Unsupported`.
- **`ticker.*`** — a constructed ID carries a symbol and its modifiers.
  `ticker.new` creates one. `ticker.modify` changes only supplied options.
  `ticker.inherit` applies the first symbol's explicit modifiers to the second
  symbol. A new chart construction replaces the previous chart kind and
  arguments, keeping session and adjustment settings. `ticker.standard` returns
  the base symbol, using the chart's `syminfo.tickerid` when the argument is
  omitted. `syminfo.prefix(id)` and `syminfo.ticker(id)` read the base symbol
  even after several calls. An `na` operand propagates. The
  [market data host](browser.md#constructed-ticker-ids) supplies the requested
  prices and decides which settings are available. Cached programs with the
  original `Ticker`, `SyminfoPrefix` and `SyminfoTicker` calls keep their
  colon-delimited strings. Recompile to use `StructuredTicker`, `TickerPrefix`
  and `TickerSymbol`. These are new call variants, so earlier readers reject a
  program using them.
- **`syminfo.*`** are host-or-default reads off `MarketData::syminfo` /
  `mintick` (see the input struct above). A host that omits a field gets the
  listed default. `syminfo.expiration_date` (epoch ms, `simple int`)
  reads the optional `SymInfo::expiration_date` — `na` by default for a
  non-expiring symbol. — **verified**:
  `syminfo_expiration_date_default_na_and_host_supplied`.
  `syminfo.cftc_code` (`simple string`) is the code of the Commodity Futures Trading
  Commission for a futures symbol, such as `"002602"`, or `na` when the host supplies
  none. The Pine reference does not list this variable, but published scripts read
  it, also [for another symbol](#the-cftc-code-of-a-symbol). — **verified**:
  `cftc_code_is_the_hosts_code_or_na`.
- **`syminfo.*` fundamentals** are company fundamental / analyst
  data the headless VM reads from optional `SymInfo` fields — **`na` by default**
  (there is no live fundamentals feed), host value when supplied. Names are listed in the
  coverage matrix. `employees`, `shareholders` and `shares_outstanding_total` are `simple int`, and
  `shares_outstanding_float` is `simple float`. The `recommendations_*` counts,
  `recommendations_date` and `target_price_date` (epoch ms) are `series int`.
  `target_price_estimates` and the analyst price targets
  (`target_price_average`/`_high`/`_low`/`_median`) are `series float`. A host
  value with a fraction is refused for the `int` fields.
  — **verified**: `syminfo_fundamentals_default_na_and_host_supplied`,
  `outstanding_total_is_an_exact_integer_and_defaults_to_na`,
  `host_metadata_integers_are_declared_as_integers`.
- **`bid` / `ask`** (MISC) are `series float` reading the optional per-bar host
  series `MarketData::bid` / `ask`; `na` by default (this VM has no tick feed). A short host series reads
  `na` past its end. — **verified**: `bid_and_ask_default_na_and_read_host_series`.
- **`chart.left_visible_bar_time` / `chart.right_visible_bar_time`** (MISC) are
  `series int` (epoch ms) reading the optional host viewport values
  `MarketData::chart_left_visible_bar_time` / `chart_right_visible_bar_time`;
  `na` by default (the headless VM processes the whole feed and has no viewport).
  — **verified**: `chart_visible_bar_time_default_na_and_host_supplied`.
- **`input.price` / `input.time`** (MISC) are host-override-or-default inputs
  (`InputKind::Price`, a `float`; `InputKind::Time`, an `int` epoch ms): chart
  click-to-place is a host concern, so each returns its `defval` or a host
  override through the ordinary `RunOptions::inputs` map. — **verified**:
  `input_price_returns_defval_and_host_override`,
  `input_time_returns_defval_and_host_override`.
- **`session.isfirstbar` and `session.islastbar`** identify the first
  available bar and the bar that reaches the session close. A missing final
  trade can leave a day with no last bar. An incomplete day does not become
  complete merely because the feed stops. Dated daily and longer bars have
  both flags. A tick chart is intraday, and its last flag needs the host's
  closing times. A feed with no dates keeps a single session for the run.
  On intraday charts a host trading-day lane identifies new days, and a
  daily `requestTimeClose` lane can supply an early close. Otherwise the VM
  uses the exchange schedule and timezone. A split session spans its break.
  A schedule without a unique overnight close needs the host closing lane.
  The regular flags follow the same schedule. Without a separate regular
  schedule, `session.ismarket` stays true and the premarket and postmarket
  flags stay false.

  All seven `session.is*` flags distinguish premarket, regular and postmarket
  bars when the host gives both `syminfo.session_hours` (the visible chart)
  and `syminfo.regular_session_hours` (the regular session). For example,
  use `0400-2000:23456` and `0930-1600:23456` for a weekday chart with
  extended hours. Both follow the exchange clock. Classify each bar by its
  opening instant. The first and last flags refer to the full session or,
  for the `_regular` forms, to the regular part. They then follow these two
  schedules and not the trading-day lane. A missing final trade need
  not produce a last bar. A daily closing lane can shorten a session. It names
  the close of the whole session, so an earlier regular close on a day that
  still has postmarket trading cannot be given.

  Intraday bars need opening timestamps. Both schedules must use the same
  weekdays and list their periods in order. The regular hours may leave out the
  first weekday of `1;0400-2000:12345`. When the chart's weekdays change on a
  date, the regular hours must name the same change
  (`extended_hours_follow_a_named_first_weekday_and_its_change`). An earlier period that starts
  after the last one ends belongs to the evening before, as in
  `2100-2300,0900-1130,1330-1500`. When the last of several periods crosses
  midnight, as in `0900-1500,2100-0230`, the list does not tell on which date
  the day ends, and the run stops. The regular periods must fit
  inside the chart and share its breaks within regular hours. An overnight
  trading day uses its closing date. A break does not restart the session.
  Rows outside all periods have no active phase. Dated daily and longer bars
  represent regular trading.

  `session.regular` and `session.extended`
  are the strings `"regular"` and `"extended"`. The name in `syminfo.session`
  defaults to `"regular"` when omitted. A host can supply a provider-specific
  name. Set the trading hours separately in `syminfo.session_hours`.
  `time_tradingday` is 00:00 UTC of the bar's trading day, in epoch
  milliseconds. — **verified**: `timeframe_period_and_isdaily_default_to_one_day`,
  `timeframe_predicates_track_the_chart_timeframe`,
  `timeframe_in_seconds_and_from_seconds_round_trip`,
  `syminfo_string_reads_default_and_host_supplied`,
  `syminfo_numeric_reads_defaults`, `session_first_and_last_bar_predicates`.

## The value model

Runtime values are `pinewasm_mir::Value`:

```text
Value ::= Na | Bool(bool) | Int(i64) | Float(f64) | String(string)
        | Color{r,g,b,t} | Ref(HandleId)
```

`na` is a first-class value, not a raw NaN convention. Non-finite floats
are normalized to `Na` at every boundary through `Value::from_f64`:
market-data reads, `PUSH_F64`, arithmetic results, and JSON
deserialization. NaN and infinity therefore never exist inside the value
domain.

**Color model (transparency, not alpha).** `Color{r,g,b,t}` stores the
three `0..=255` RGB channels plus **transparency** `t` in `0..=100`
directly as a floating-point percentage. `t = 0` is fully opaque, `t =
100` fully transparent. Paint serialization normalizes `1 − t/100` to
four decimals and then rounds `255 * alpha` to the nearest byte, according to
the test-pinned paint serialization contract. A `#RRGGBBAA`
literal becomes `t = 100 * (1 − alphaByte/255)` at parse time; all 256
literal alpha bytes round-trip exactly. Constructors, input defaults and
overrides, gradient transparency and `ta.valuewhen()` color captures retain
fractions until the paint boundary. Color accessor values use
PineWASM's rounding rule. A
`color.new(c, transp)` value and a named constant with the same channels are
bit-identical and plot the same — **verified by test**
`color_new_value_plots_identically_to_a_named_color`
(`crates/pinewasm_vm/src/tests.rs`). The `color.*` functions
(`color.new`/`rgb`/`from_gradient`, `color.r/g/b/t`) run on the pure-builtin
engine and **clamp** every out-of-range channel/transparency argument rather
than wrapping or panicking — **verified by tests**
`color_rgb_clamps_out_of_range_channels_without_panicking` and
`color_from_gradient_clamps_out_of_range_value`. `color.from_gradient`
interpolates all four channels linearly and pins to the endpoint colors
outside `[bottom_value, top_value]`.

Current source emits float-returning `color.r/g/b/t` operations.
Integer-returning bytecode tags and whole-percentage JSON numbers remain
readable. Native ABI v6 still carries a whole transparency percentage in its
packed RGBT byte: fractional or unproved producers use the VM fallback, and fractional input overrides must reroute before native execution.
The alpha rule has focused executable tests.

`Int` carries exact 64-bit semantics: integer arithmetic is checked, and
overflow (as well as division/remainder by zero) yields `Na` rather than
wrapping — **verified by tests** `int_overflow_is_na`,
`unary_minus_overflow_is_na`, and `division_and_modulo_by_zero_are_na`
(`crates/pinewasm_vm/src/tests.rs`); the overflow-to-`na` rule is an
**assumed** design choice, pinned by those tests.

- Non-finite _input data_ reads as `na` — **verified by test**
  `non_finite_market_data_reads_as_na`.
- The `from_f64` normalization itself — **verified by test**
  `non_finite_floats_become_na` (`crates/pinewasm_mir/src/value.rs`).

The Rust JSON format maps `Na` to `null`, `Bool` to boolean, `Int` and `Float`
to JSON numbers, and `String` to string — **verified by test**
`json_round_trip` (`crates/pinewasm_mir/src/value.rs`) and
`golden_close_difference_example` (`crates/pinewasm_compiler/tests/pipeline.rs`,
asserting the plot serializes as `[null,2.0,-1.0]`). That JSON mapping is
deliberately asymmetric: `Int` serializes as a number, but whole JSON numbers
deserialize to `Float` — **verified by test**
`int_serializes_as_number_but_deserializes_as_float`
(`crates/pinewasm_mir/src/value.rs`). The direct WebAssembly binding does not
round an `Int` through JSON: it emits Rust `i64`/`u64` fields as JavaScript
`bigint`. See [browser.md](browser.md#wire-rules) for the JavaScript wire and
the required JSON-persistence codec boundary.

## Collections: the reference-value heap

The **`array<T>` core**, **`map<K, V>` operations**, and **`matrix<T>`
operations** are all implemented end-to-end: the VM instantiates
a `Heap` per run from `RunOptions.max_collection_elements` and executes the
`array.*`, `map.*`, and `matrix.*` operations through the single generic
`CALL_COLLECTION` opcode (see [ir.md](ir.md)), reachable via namespace calls,
method calls (`a.push(x)`), `<type>` generic constructors, and `for … in`
iteration. The reference-value model below applies to all three shapes.

Collections (`array`, `matrix`, `map`) are **reference-typed**. A collection value is a `Value::Ref(HandleId)` — a handle into a
per-run heap — **not** the collection's contents. The heap lives in
`pinewasm_mir::heap`:

```text
Heap       = arena of HeapObj, indexed by dense HandleId (from 0)
HeapObj   ::= Array  { elem_ty, items }
            | Matrix { elem_ty, rows, cols, items }   // row-major
            | Map    { key_ty, val_ty, entries }       // insertion-ordered
            | Object { type_id, fields }               // user-defined record
ElemType  ::= float | int | bool | string | color
            | object(type_id)                          // an object type, by its type_id
```

**Reference semantics.** Assignment copies the handle, so two variables can
alias one heap object and observe each other's mutations — this is
the intended behavior, not a value copy. The value-level half
(handle copy = aliasing) is **verified** by
`ref_handle_copy_aliases_same_object` (`crates/pinewasm_mir/src/value.rs`); the
heap-level half (a push through one handle is visible through an aliased
handle) is **verified** by `aliasing_two_handles_observe_one_mutation`
(`crates/pinewasm_mir/src/heap.rs`).

**Lifetime.** The VM collects unreachable heap objects at bar boundaries, when
one of three counts reaches a threshold (`GcThresholds`): the objects the run
ever made, its live elements or its live objects. It marks persistent slots,
the cells each slot can still read, operand values, and live
drawings. A slot that never held a reference is skipped, however deep its
history is. An unrelated dynamic numeric window can enlarge the shared history
ring without keeping every short-lived collection in it alive. A `var`-held
collection persists through its carried-forward handle. These cases are
verified by `a_collection_skips_the_series_that_never_held_a_reference`,
`unrelated_dynamic_window_does_not_pin_bar_local_arrays`,
`collection_history_reader_survives_unrelated_dynamic_window_gc`, and
`persistent_collections_survive_collection`; handle aliasing is verified by
`aliasing_two_handles_share_mutations`.

The first such clean-up is due at 4,096 objects made or at 50,000 live elements
(half of a smaller element budget). The next one is due when the run has made
twice as many objects as at the last one, and at least 4,096, or has used half
of the room that was left in the element budget, of which at most 100,000 count,
or in the budget of 1,000,000 live objects. A run that keeps 100,000 or more
elements or objects under a larger budget first adds one for every sixteen it
keeps, because a clean-up visits all of them and charges no instructions. While
it keeps fewer than 1,000,000 elements, it adds at most half of the room that
is left in the element budget.

Garbage alone therefore exhausts neither budget: a run stops for what it keeps,
or for one bar that creates more than half of what is left. The exception is a
run that keeps at least 1,000,000 elements or 100,000 objects, and more than
eight ninths of that budget. It can reach the limit before its garbage is
collected, and does so if it keeps more than sixteen seventeenths.

A compiled module cannot reuse the memory below a record that it placed above
garbage, so its memory grows with the garbage that waits. That is why no more than
100,000 elements of the budget count: while a run keeps fewer, at most 50,000
elements of garbage wait, and what the last bar created.

The interpreter and the compiled modules that collect do so at the same bars, and
reach a limit at the same instruction. A live bar is cleaned up as a history bar
is, when it opens. **Verified** by
`garbage_alone_never_reaches_a_limit`,
`a_collection_is_due_when_half_of_the_room_is_taken`,
`a_small_budget_stops_no_run_that_fits_in_it`,
`a_run_that_keeps_nearly_all_of_a_large_budget_stops_at_the_limit` and
`a_live_run_reaches_a_limit_where_a_history_run_does`
(`crates/pinewasm_vm/src/tests/collection_sizes.rs`),
`a_heap_that_is_all_the_hosts_is_collected_when_the_interpreters_is`
(`crates/pinewasm_vm/src/aot_host.rs`), and
`garbage_alone_never_spends_the_object_budget`,
`both_engines_collect_at_the_same_element_counts`,
`both_engines_collect_at_the_same_object_counts`,
`both_engines_let_a_nearly_full_object_budget_wait` and
`the_history_of_a_series_does_not_delay_a_collection`
(`crates/pinewasm_aot/tests/differential.rs`), and for a module's memory by
`a_long_run_leaves_little_garbage_below_what_it_keeps`
(`crates/pinewasm_aot/tests/standalone_wasm.rs`).

**Size limits.** One array or matrix holds at most 100,000 elements, and one map
50,000 pairs, whatever else the run holds. A host cannot change these limits.

**Element budget.** All collections and objects of a run share one budget of
live elements, `max_collection_elements` (default 4,000,000; see the
resource-limits table). An array item, a matrix cell, a map pair and a field of
an object or drawing each count as one. This is the guard against unbounded
growth, such as a loop that keeps creating arrays. A run also holds at most
1,000,000 live objects, which bounds collections that have no elements.

Both are checked before a collection is built (`Heap::check_new`) or grows
(`Heap::reserve_growth`), its own size first. A failure is a structured
`HeapLimitError`, never a panic, and leaves the collection and the budget as they
were; shrinks call `Heap::release` to return budget. An emptied collection
returns its memory too: a collection that shrinks keeps room for at most four
times the elements it holds, or for four elements if that is more (**verified** by
`a_collection_gives_its_memory_back_as_it_shrinks`). The VM maps
`HeapLimitError` to a structured `CollectionLimitExceeded` `RuntimeError` whose
message names the limit. **Verified** end-to-end by the tests in
`crates/pinewasm_vm/src/tests/collection_sizes.rs` and by
`heap_limit_bomb_is_structured_error_no_hang`
(`crates/pinewasm_vm/src/tests.rs`); the mechanism itself by
`each_kind_of_collection_has_a_size_limit`,
`reserve_enforces_limit_with_structured_error`,
`alloc_that_overflows_limit_fails_without_allocating`, and
`zero_limit_rejects_every_growth`.

**Structured error kinds.** Supported user-program failures use structured
errors; a panic is a defect, not part of the public contract. Collection
operations raise three `RuntimeErrorKind`s: `CollectionIndexOutOfBounds`
(an out-of-range `array.get`/`set`/`insert`/`remove`/`slice`/`fill` index, or
`first`/`last`/`pop`/`shift` on an empty array). The numeric index range for
`get`/`set`/`remove` is `[-size, size)`. For `insert` it is `[-size, size]`
because `size` appends. All four resolve negative indices before mutation.
The other two kinds are `CollectionLimitExceeded` (above) and
`NaMethodReceiver` (calling a
method on an `na` array **or** `na` map — an unassigned collection variable is
`na`; `map.*` has no index errors, but a lookup on an `na` map is this error).
Each is a structured error that aborts the run at that bar (`bars_executed`
reflects the abort); all three are **verified** (`oob_get_is_structured_error_and_aborts`,
`oob_set_insert_remove_are_structured_errors`, `pop_on_empty_is_structured_error`,
`na_method_receiver_is_structured_error`). `na(arr)` on a live array is `false`
(`na_of_array_works`).
A missing (`na`) index is distinct: `array.get` returns `na`, or `false` for a
bool array (**assumed**, from the rule for bools), and `array.set`
leaves the array unchanged, covered by local regression tests and
`missing_array_index_returns_na_and_makes_set_inert`.
An `na` map key is not an error either (see
[`na` keys](language-support.md#collections-maps)). A `bool` key without data is
`false`. Only a program that is built by hand can push `na` for a `bool` key,
which is a `TypeMismatch`.

**Wire format.** A raw handle is meaningless outside its run and never appears
as a plot value (plots are scalar), so `Ref` serializes to `null` — the same
one-way policy as `Int`/`Color` — **verified** by
`ref_serializes_as_null_and_renders_as_handle`.

**Displaced table identity.** A table displaced by a new table at the same
position remains `na`-observable, but collection search retains its original
lifetime identity. Thus two distinct displaced tables remain distinct in
`array.indexof`, `array.lastindexof` and `array.includes`; a literal `na`
does not match either one. The
[test source](../crates/pinewasm_compiler/tests/retired_table_identity.rs)
pins this distinction, with additional checks for aliases, maps,
matrices, object fields and copies. Scalar comparisons still observe the
displaced value as `na`, and its wire representation remains `null`.
An alias of a deleted table keeps only the number of its columns and rows, which
`table.cell` and `table.clear` check. It has no identity, so a collection search
never finds it.

The identity is assigned to the owning table object, preserved by in-process
heap cloning, and copied into a retired value without retaining a heap root.
Its checked run-local counter does not rewind on rollback or reset at AOT
host-state boundaries. Serialized `Heap`/`HeapObj` data omits this metadata;
it is structural data, not a resumable identity-preserving VM snapshot.

**Realtime rollback.** The realtime segment (see below) snapshots mutable
per-bar state before each re-executed tick. The VM clones the bar-start heap.
The roots include `varip` references and bar-start objects with marked
fields reachable through ordinary variables. Before tracing these roots,
the interpreter restores ordinary user-defined fields to their bar-start
values. A reference restored this way retains its identity. Its target's
mutations survive only when an independent persistent edge reaches it.
For an object created during the open bar, the first write records the
field's construction value. A newly allocated collection without committed
contents remains reachable through that baseline. A kept request program
that frees its garbage between two ticks treats the marked owners of the bar's
start and these construction values as reachable. Built-in objects,
collections and older programs, which mark no field and no slot, keep their
transitive behavior. An ordinary field of an object made on the open bar returns to
the collection that it was constructed with, and that collection keeps what
the earlier ticks put in it. The first-write log and traversal scratch space share the
snapshot's exclusion from `max_vm_bytes_per_run`.

So an object made on the open bar has no bar-start values to return to. On
each later tick of the bar, its ordinary fields have the values it was
constructed with, not the values that the script assigned afterwards:

```pine
type Level
    float price
    float seen
    varip float touched

varip Level last = na
if barstate.isnew
    last := Level.new(close, 0)
    last.seen := 1
    last.touched := 1
```

On the bar's first tick `last.seen` and `last.touched` are both 1. On its second
tick `last.price` is still the close of the first tick, `last.seen` is 0 again
and `last.touched` is 1. To keep a value, pass it to the constructor, as
`price` does, or mark the field `varip`. The values that the fields have when
the bar closes are the bar-start values of the next one
([`an_object_made_on_the_open_bar_returns_to_its_construction_values`](../crates/pinewasm_compiler/tests/varip_fields.rs)).

On rollback the VM preserves the resulting graph, overlays mutations to preexisting objects
at their stable handles, and packs reachable post-snapshot objects into a dense
suffix while rewriting their nested references. Other non-`varip` heap
mutations are rolled back, and unreachable tick-local allocations are dropped.
The merge checks the configured element and live-object caps and reports a
structured runtime error if the preserved graph cannot fit. Cost includes the
heap snapshot clone plus traversal and copying of the reachable `varip` graph
on each rollback; snapshots and overlay copies are outside the deterministic
`max_vm_bytes_per_run` counter.

**Nested collections** are not representable at the value layer (`ElemType`
has no collection case: it admits the five scalar types and an object type).
The language forbids nested collections except through UDTs; the
type checker rejects them with `E0234` (tracked in the coverage matrix).

**User-defined-type objects** are the fourth `HeapObj` shape,
`Object { type_id, fields, table_identity }`, and are **reference values on the same heap** — so
they inherit every property above for free. A `type Name` declaration records one
`ObjectTypeDecl { name, field_count, field_lanes, varip_fields }` in the program's `object_types` table;
`Name.new(...)` allocates a fresh `Object` whose `fields` vector holds the field
values in declaration (slot) order and pushes a `Value::Ref`. Because objects are
handles: assignment copies the handle (two variables alias one object — a
mutation through one is visible through the other, **verified** by
`udt_aliasing_two_vars_one_object`), `var`-held objects persist across bars
(**verified** by `udt_field_write_across_bars_via_var`), and the realtime-bar heap
snapshot rolls a mutated object back on a discarded tick exactly as it does a
collection. `Name.copy(obj)` is a **shallow** copy: a NEW handle whose `fields`
are cloned, independent of the source (**verified** by `udt_copy_is_independent`).
Field values may themselves be `Value::Ref` (a UDT- or collection-typed field), so
objects form graphs — a self-referential `type Node { int val; Node next }`
builds a linked list walked through the `next` chain (**verified** by
`udt_self_referential_linked_list_walk`). An **unassigned object variable is
`na`**; reading or writing its field is the structured `NaFieldAccess` runtime
error (never a panic — **verified** by `udt_na_object_field_read_is_structured_error`
and `udt_na_object_field_write_is_structured_error`). Scalar field typing is
enforced statically by the checker (`E0236`/`E0237`); the heap stores field values
positionally, so field access is an O(1) indexed read/write on the `fields` vector.

## NA semantics

`and`/`or` **short-circuit**: the rhs is skipped exactly when
the lhs alone decides (`false and …`, `true or …`), so a guarded rhs never
runs — `array.size(a) == 0 or array.get(a, array.size(a) - 1) != x` is safe
on an empty array (**verified** by `or_short_circuits_a_true_lhs_before_a_faulting_rhs`,
`and_short_circuits_a_false_lhs_before_a_faulting_rhs`), and a stateful
`ta.*` call in the rhs does not execute on skipped bars (the behavior
W0008 warns about — **verified** by `lazy_or_skips_a_stateful_ta_call_in_the_rhs`).
This holds even when the rhs desugars into statements — an `if`/`switch`
expression chain or an inlined user-function's leading statements/argument
temps — which the semantics layer would otherwise hoist ahead of the operator:
such an rhs lowers to a real branch (`if L == true/false …`) so those
statements run only when the lhs does not short-circuit (**verified** by
`or_short_circuits_hoisted_rhs_statements_from_an_inlined_udf` and its `and`
mirror). The result takes the stronger qualifier of its two operands either
way, so `simple bool b = use and f(3) > 0` is accepted when both sides are fixed
for the run (**verified** by
`a_right_side_with_statements_is_as_fixed_as_the_same_value_in_a_variable`).
The ternary `?:` is lazy: a ternary with a non-literal arm lowers
to branch blocks joined through a hidden result slot, so only the selected
arm runs (**verified** by `ternary_does_not_advance_unselected_ta_state` and
`ternary_size_guard_skips_out_of_bounds_get`). Literal-only arms keep
`SELECT`. Test names below
refer to `crates/pinewasm_vm/src/tests.rs` unless noted.

| Construct                                        | Rule                                                                             | Status                                                                                                                                                                                                                        |
| ------------------------------------------------ | -------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `+ - * / %` with an `na` operand                 | result is `na`                                                                   | **verified**: `na_propagates_through_arithmetic_and_comparison` (float); int shares the same propagation path (`pop_int` returns `None` for `na`), pinned via history reads in `int_values_persist_in_user_slots_and_history` |
| unary `-` on `na`                                | `na`                                                                             | assumed (same code path as arithmetic; no dedicated test)                                                                                                                                                                     |
| float `/` by zero, float overflow                | non-finite raw result → `na`                                                     | **verified**: `division_by_zero_is_na`, `division_and_modulo_by_zero_are_na`                                                                                                                                                  |
| float `%`                                        | remainder with the sign of the dividend (assumed); `x % 0` → `na`                | **verified**: `modulo_int_and_float`, `division_and_modulo_by_zero_are_na`                                                                                                                                                    |
| int `/`                                          | float, keeps its fraction (`7 / 2` is 3.5); `/ 0` → `na`                       | **verified**: `int_division_keeps_its_fraction`, `division_and_modulo_by_zero_are_na`                                                                                                                                         |
| int `%`                                          | remainder with the sign of the dividend (assumed); `% 0` → `na`                  | **verified**: `modulo_int_and_float`, `division_and_modulo_by_zero_are_na`                                                                                                                                                    |
| int overflow (any op, incl. unary `-`)           | `na` (checked arithmetic; assumed)                                               | **verified**: `int_overflow_is_na`, `unary_minus_overflow_is_na`                                                                                                                                                              |
| mixed int/float arithmetic, comparison, equality | int side promoted to float (explicit compile-time coercion)                      | **verified**: `mixed_division_is_float`, `int_comparisons_and_mixed_comparisons`                                                                                                                                              |
| `< <= > >= == !=` with a missing numeric operand | result is `false` | VM: `missing_numeric_comparisons_are_false_in_v6`; native Wasm: `missing_numeric_comparisons_return_false_in_compiled_wasm`. All six operators, int/float and either/both operands missing. |
| `< <= > >=` on ints                              | exact i64 comparison                                                             | **verified**: `int_comparisons_and_mixed_comparisons`, `bar_index_is_int_and_supports_modulo`                                                                                                                                 |
| `== !=` with a missing operand of any type | Both yield `false`. Comparing an ID directly to the `na` literal is a compile error. | **verified**: `missing_numeric_comparisons_are_false_in_v6`, `missing_string_color_and_enum_comparisons_are_false_in_v6`, `drawing_id_equality_requires_two_live_ids_and_compares_identity`; in a requested expression `a_comparison_in_a_request_is_never_missing` (`crates/pinewasm_compiler/tests/missing_bools.rs`). Compiler: `drawing_id_equality_is_same_kind_only_and_rejects_bare_na`. |
| `and` | `false and x = false`; `true and true = true` | **verified**: `logic_follows_kleene_semantics` |
| `or` | `true or x = true`; `false or false = false` | **verified**: `logic_follows_kleene_semantics` |
| `not` of a bool without data | `true`: the bool is `false` | **verified**: `a_bool_without_data_is_false` (`crates/pinewasm_compiler/tests/missing_bools.rs`) |
| `if` condition without data | false: the else branch (if any) runs | **verified**: `na_propagates_through_arithmetic_and_comparison`, `logic_follows_kleene_semantics` |
| `?:` condition without data | false: the else value | **verified**: `ternary_na_condition_selects_the_else_branch` |
| plotting `na`                                    | the bar's plot cell is `null` in output                                          | **verified**: `core_example_produces_na_2_minus1`, `golden_close_difference_example`                                                                                                                                                 |
| non-finite market data                           | reads as `na`                                                                    | **verified**: `non_finite_market_data_reads_as_na`                                                                                                                                                                            |

A bool of a compiled script is never `na`
([below](#bools-without-data)). A program that is built by hand can
still push an `na` where a bool is expected. There `and` and `or` are Kleene
three-valued logic: `na` behaves as "unknown", so an operand that already
determines the result (`false` for `and`, `true` for `or`) wins regardless of the
other side, and otherwise the result is `na`. `not na` is `na`, and a condition
that is `na` counts as false.

### Pure builtins and na

Most `CALL_PURE` functions propagate `na`: any `na` argument produces
an `na` result. Among the exceptions are:

- `na(x)` pushes a plain bool, never `na`
  itself — **verified by test** `na_function_on_history_and_literals`. It is
  `true` for `na`, for empty text and for a deleted or evicted drawing.
- `nz(x, replacement)` pushes `x` unless it is `na`, else the
  replacement; the compiler materializes the typed default (`0`, `0.0`, or
  `#00000000` for a color) when the replacement is omitted — **verified by test**
  `nz_replaces_na_per_type`.
- `bool(x)`, `str.contains`, `str.startswith` and `str.endswith` push `false`,
  since a bool is never `na` — **verified by tests** `cast_bool_semantics` and
  `a_string_test_on_a_missing_string_is_false`
  (`crates/pinewasm_compiler/tests/missing_bools.rs`).
- `str.trim` pushes an empty string.
- `str.tostring` writes an `na` value as `NaN`, and `str.format` does so for an
  `na` value of a placeholder. An `na` `format` of `str.tostring` counts as
  omitted.
- An `na` `begin_pos` of `str.substring` and an `na` `time` of
  `str.format_time` count as 0.
- `timeframe.from_seconds` of `na` is `"0D"`.

Domain errors are not runtime errors: `math.sqrt(-1)`, `math.log(0)`,
`math.asin(2)`, and float overflow produce non-finite raw results that
normalize to `na` (`Value::from_f64`), and `math.abs(i64::MIN)` or a
`math.floor`/`math.ceil`/`math.round` result outside the i64 range is
`na` like any other checked-int overflow — **verified by tests**
`math_sqrt_pow_exp_log_hand_computed`, `math_trig_hand_computed`,
`math_abs_preserves_int_and_float`, `math_floor_ceil_hand_computed`
(`crates/pinewasm_vm/src/tests.rs`).

### `math.log` rounding

`math.log` returns the natural logarithm correctly rounded to the nearest
binary64 value, on every target: the interpreter, linked WebAssembly and AOT
artifacts all call the same `pinewasm_num` implementation
(`crates/pinewasm_num/src/ln.rs`). Two kernels compute it, and they never
disagree, because each returns only the correctly rounded value:

- A fast kernel reduces the argument exactly with a 128-entry table and
  evaluates the logarithm in binary64 arithmetic as an unevaluated sum
  `sum + tail`. The module documentation proves that its error is below
  `2^-52 * r^2 + 2^-84 * |w|`, where `r` (`|r| < 2^-7`) is the reduced
  argument and `w` the exact table term; that is at most about
  `2^-59 * |ln(x)|`. When `|tail|` plus this bound stays below half the gap
  to the next binary64 value, every value within the bound rounds to `sum`,
  so `sum` is the result.
- Otherwise an integer interval kernel decides. It evaluates the logarithm
  with up to 192 fractional bits, enough to round every binary64 argument.

The fast kernel decides more than 99.9% of the arguments in each tested
family; the interval kernel handles only those whose logarithm lies very close
to a rounding boundary. Tests in `ln.rs` recompute every table constant with
the interval kernel, measure the fast kernel's error against its bound, check
that every result it decides is the interval kernel's result, and require it
to decide at least 99.5% of each random input family.
`crates/pinewasm_num/tests/log_cost.rs` fails when `math.log` costs more than
four times the pinned `libm` logarithm in an optimized build.

`math.log10` is correctly rounded in the same way. Each kernel scales its
unrounded sum by `1/ln(10)`, so the natural logarithm is never rounded first
(`crates/pinewasm_num/src/ln/decimal.rs`).

### Exponentials, powers and trigonometric functions

The interpreter and generated modules evaluate `math.exp`, `math.pow`,
`math.sin`, `math.cos` and `math.tan` in `pinewasm_num`. A table
reduction retains the low part of the calculation until the final rounding
step. Near a rounding boundary the implementation uses a fixed-point
interval with 320 fractional bits. Large angles use a 1,408-bit
approximation to `2/pi` to select the quadrant. Exact halfway powers
round to the even significand.

An angle of 262,144 or more, such as `math.sin(time)`, and an exact halfway
power always take the interval. Such a call takes some microseconds in an
optimized native build, 20 to 250 times as long as with the pinned library,
and still counts as one instruction.

For a power or trigonometric result that an interval cannot decide,
the pinned math library supplies the fallback. The inverse trigonometric
functions retain their original implementation. The [rounding tests](../crates/pinewasm_num/tests/rounding.rs)
check individual inputs against high-precision references. A platform or
charting service that rounds differently can still differ in the last bit.
Recompile cached programs and modules together when changing compiler
versions.

### `math.random` determinism

The VM draws from a splitmix64 sequence for each distinct seed. Each
successful draw advances only that seed. Two calls with the same seed use
successive values, even when a call with another seed falls between them.
An `na` bound or an `na` seed returns `na` and leaves all positions
unchanged.

A call that leaves the seed out draws from the run seed,
`RunOptions::random_seed` (`randomSeed` in JavaScript). Without a run seed it
draws from a fixed built-in seed, so every run of a program gives the same
numbers. An app gets different numbers on each run when it passes a new run
seed each time. When it passes the same run seed again, the run repeats.
Every signed 64-bit integer is a valid run seed. The numbers are predictable,
so do not use them for security.

The run seed never changes the sequence of a call with a `seed` argument, also
when the two seeds are equal: both kinds of call then read the same sequence,
each from its own position. One seed is special. A call that passes the
built-in seed, `6840227782638526189`, shares its position with the calls that
leave the seed out, with and without a run seed (*assumed*). Its sequence
stays the same, but it takes a later number when the script makes more unseeded
draws before it, and a run seed can change how many the script makes. See
`random_seed_never_changes_a_call_with_a_seed_argument`,
`built_in_seed_and_unseeded_calls_share_a_position` and
`a_changed_number_of_unseeded_draws_moves_only_the_built_in_seed`.

A replay starts at the positions from the beginning of that bar. Each
additional seed reserves 48 logical bytes against `max_vm_bytes_per_run`
for its counter and rollback record. The reservation lasts for the run,
including for keys seen only on provisional ticks. The built-in seed and the
run seed need no memory of their own.

Given the same program, data and options, PineWASM reproduces the same
sequence. It does not try to reproduce another platform's random numbers.
See `math_random_interleaved_seeds_use_independent_positions`,
`dynamic_seed_replay_matches_only_the_committed_prices` and
`a_run_seed_survives_live_ticks_and_reruns`.

## Plots

- One plot slot per syntactic `plot(...)` call site, allocated in source
  order at compile time; the optional constant-string second argument
  becomes the slot's `title` (**verified**:
  `plot_with_title_and_slot_allocation` in
  `crates/pinewasm_semantics/src/tests.rs`, plus the `plot_titles.pine`
  fixture).
- Per-bar default is `na`; the top-level `plot` call writes its series value
  to the current bar's cell (**verified**: `if_else_branches_choose_plot`).
- Output shape: `PlotSeries { slot, title, values }` with one value per resident
  output bar. One-shot runs expose committed bars and truncate to
  `bars_executed` on early abort. An [`IncrementalSession`](rust-api.md) also
  exposes its open forming realtime bar, so `values.len()` can be
  `bars_executed + 1` until that bar closes. A host that only needs that bar can
  take it as a per-tick sample instead of a full-lane snapshot, which is what
  keeps the cost of one realtime tick independent of the resident history.

### Historical calculation windows

A positive constant `calc_bars_count=N` on an indicator or strategy makes
the last `N` historical bars available to the script. The compiler accepts
counts in the unsigned 32-bit range. Zero, omission and counts larger than
the available history use all available bars. The host's `maxBars` selects
a prefix first. The VM still validates and budgets the entire supplied feed.

At the first accessible bar, `bar_index` is zero and `barstate.isfirst` is
true. History references cannot reach earlier bars. Series, TA state and
trade accessors use those same indices. Timestamps keep their original
values and separately supplied requested candles keep their own clocks.
Rerunning the last bar or appending realtime bars preserves the origin.

PineWASM **assumes** that the count limits the script and not its requests,
because each
[`request.*()` call has a count of its own](https://www.tradingview.com/pine-script-docs/release-notes/#may-2024),
which by default covers all available data. So `request.security`
groups the full chart feed, evaluates its expression there, and is read
from inside the window. A requested bar that opened before the window keeps
its early chart bars. Completed requested bars, `ta.*` state, variables and
`bar_index` inside the request match a run without the count. This includes
requests on the chart's own timeframe and the
[calculation on lower-timeframe bars](#expressions-on-lower-timeframe-bars)
of `request.security_lower_tf`. `time(timeframe)` and
`time_close(timeframe)` read the same full buckets, but a positive
`bars_back` cannot reach a chart bar before the window. Functions that
calculate on the script's bars, such as `ta.pivot_point_levels`, stay inside
the window. A windowed run keeps the full price and time lanes for requests
beside the script's shorter ones, and the memory limit counts both.

The host uses full chart positions for ticks, traces, error locations,
events, drawings, trades and committed bar counts. Plot, color and palette
lanes carry missing values before the first execution. Idle strategy rows
retain starting equity, zero margin and the host conversion rate. The
`strategy.calcBarsCount` run option replaces a positive strategy declaration,
including zero to select all bars. A host override without a positive
declaration retains absolute numbering. Recompile an indicator to change
its count. Existing compiled programs retain their original behavior.

### Indicator calculation periods

With `indicator("Two hours", timeframe = "120")`, the batch interpreter
evaluates the script once per confirmed two-hour bar on a shorter chart.
OHLCV, history, state, `bar_index` and `timeframe.period` all belong to
that calculation feed. Omitting the period, setting it to `""` or choosing
the chart's own period keeps chart execution, however the two are written:
`"1440"` and `"D"` are the period of a `1D` chart. A calendar week or month
is not the fixed width that is as long, so `"7D"` is not the period of a
`1W` chart. A script whose declaration has a `timeframe` argument, even `""`,
cannot draw objects or call `alert()`.
A positive `calc_bars_count` counts calculation bars (*assumed*). `timenow`
without a supplied clock is the close of the last confirmed calculation bar.

The chart still determines the output length. A calculation bar becomes
visible on the first supplied chart close that reaches its end. By default
the intervening rows are missing. With `timeframe_gaps = false`, values
and colors repeat from the last publication. Events such as logs and
`alertcondition()` triggers appear only once. If two bars become observable
together, both events survive and the newer plot value wins. A `maxBars`
cutoff cannot reveal the developing bar. Runtime errors point to the
chart row where the failed calculation would first appear.

Supply chart timestamps and an unambiguous closing clock. The VM uses
same-symbol `requestBars` when supplied. Otherwise it groups chart OHLCV
and uses `requestTimeClose`, a continuous session, or supported daytime
session boundaries for fixed periods up to one day. On a known grid, a
late first trade leaves the calculation bar's opening timestamp unchanged.
A first period that the chart covers only in part is built from the bars
that exist: it opens at the first supplied price, and its volume, high and
low cover those bars alone. Its `time` is still the start of the period.
A `tradingDay` lane may start at any bar of that period.
A `requestTimeClose` lane alone supplies no opening time. Its groups use
the first observed chart open. Supply `requestBars` to specify both clocks.
Chart bars must fit
inside their calculation bars. Each supplied calculation bar through the
last chart bucket must contain a chart bar. The resampling workspace and
the expanded result count toward the VM memory limit.

`plot(..., offset = n)` stays a display setting that the host applies. The
result carries `n` in the plot's style and leaves every value on the chart
row where its calculation bar became visible. A host that shifts by chart
bars, as it does for any other script, therefore moves the plot by `n` chart
bars, not by `n` calculation bars.

Changing periods currently requires historical batch execution on a
time-based chart. The VM rejects lower periods, realtime or incremental
projection, external source lanes and requests that need host rows in
the new frame, such as `request.footprint`. Fixed same-symbol price requests and request expressions
can run over confirmed calculation bars when the host supplies no custom
request clock or request bars.

### `indicator(...)` display parameters

`indicator(...)` accepts the parameter names listed in the coverage matrix, in the positions listed there.
Covered display values are const-folded during analysis
(`indicator_display_params_compile_and_max_counts_const_fold`). Full parameter
semantics remain tracked in the coverage matrix.
Most are display/metadata-only in this headless VM (a matrix note flags each):
`shorttitle`/`overlay`/`format`/`precision`/`scale`/
`explicit_plot_zorder`/`behind_chart`. `timeframe_gaps` is
accepted only with a `timeframe` argument. In `indicator(...)` and
`strategy(...)`, `format` takes `format.inherit`, `format.price`,
`format.volume` or `format.percent`. Any other string, `format.mintick`
included, is `E0219`. A value that the compiler does not work out for a
declaration is `E0205`, even if it would be one of the four. Examples are the
result of a `switch` or `if`, a variable that is assigned again and a name from
a tuple. With such a value, `overlay`, `explicit_plot_zorder`, `behind_chart`
and `dynamic_requests` of `indicator(...)`, and both flags of `library(...)`,
keep their default and the compiler warns with `W0018`. A `shorttitle` of
`indicator(...)` is left out with `W0015`. `strategy(...)` refuses it: such a
string is `E0205`, and such a bool or number is `E0219`. `dynamic_requests = false` keeps
`request.*()` calls out of local scopes and requires fixed symbols and
timeframes, as it does for `strategy(...)` and `library(...)`. An input or
chart property can cause `and` or `or` to skip the right operand. A request
inside that operand, even through a function, produces `E0242` in this mode.
To run the request unconditionally, assign its result to a variable before
the logical expression.
`calc_on_every_tick` belongs to `strategy(...)`, not `indicator(...)`, and is
rejected on indicators. The `IndicatorInfo.calc_on_every_tick` field is
kept as false for wire/API compatibility and does not gate execution.
Indicators re-execute when the host supplies realtime updates
(`varip_counts_ticks_var_counts_bars` covers the VM tick path).
The four **drawing count caps** are _honored_:
`max_lines_count`/`max_labels_count`/
`max_boxes_count` (const int, up to 500; `0` keeps no drawing of that kind) and
`max_polylines_count` (const int, up to 100). A negative value, and zero for
polylines, is `E0219`. They
thread HIR → MIR → CSIL (`ProgramMetadata.drawing_caps`) to the VM's
`DrawingRegistry`, where each **overrides** the default oldest-first live-object
GC cap (default ~50) for its kind. `linefill` has no count parameter and keeps
the default. **Verified**: `indicator_max_lines_count_overrides_the_gc_cap`
(`max_lines_count=100` + 120 lines keeps the newest 100).
A count above the limit is held at the limit, with warning `W0019`, here and in
`strategy(...)`: `max_boxes_count = 1000` keeps the newest 500 boxes
(`a_drawing_count_above_its_limit_is_held_there_with_a_warning`). *Assumed*: the
Pine reference gives the limits and does not say what a greater number does.

Published scripts also pass `linktoseries`, a bool that the Pine reference does not
list. `indicator(...)` and `strategy(...)` accept it by name as a const bool and
ignore it, with warning `W0019`
(`linktoseries_has_no_effect_and_gives_a_warning`).

### Table cells

A `table` drawing carries an out-of-line **2D cell grid** keyed by the table's
heap handle, stored on the `DrawingRegistry` (so it is snapshotted/restored with
the live registry and heap on realtime rollback). The grid is **sparse** — only
cells written by `table.cell(...)` / `table.cell_set_<attr>(...)` /
`table.merge_cells(...)` exist — and bounded by the table's declared
`columns × rows` (validated at `table.new`); a `(column, row)` outside those
bounds is a structured `CollectionIndexOutOfBounds` runtime error — never a
panic. `table.cell` on a table variable that was never assigned is a
`NaFieldAccess` error; the other cell functions do nothing there. On a deleted
table all of them do nothing, but `table.cell` and `table.clear` still check
their coordinates against its size. On a table that a later table at the same
position replaced, they do nothing with any coordinates. Each cell holds the
optional attributes `text`/`width`/`height`/`text_color`/`text_halign`/
`text_valign`/`text_size`/`bgcolor`/`tooltip`/`text_font_family`/
`text_formatting` plus a `merged` flag; `table.clear(start_column, start_row,
end_column?, end_row?)` removes an inclusive cell range (the end defaults to the
start). The final grid is
serialized under `RunOutcome.drawings.tables[i].cells` — a `{ column, row,
merged?, attrs }` list in `(column, row)` order, carrying only the attributes
that were written (the serde types in
[`crates/pinewasm_vm/src/lib.rs`](../crates/pinewasm_vm/src/lib.rs) define the
authoritative shape). **Verified**:
`table_cell_sets_text_and_bgcolor_serialized`,
`table_cell_set_text_mutates_existing_cell`, `table_clear_removes_a_cell_range`,
`table_merge_cells_marks_the_span`, and
`table_cell_out_of_range_is_structured_error_no_panic` in
`crates/pinewasm_vm/src/tests.rs`.

### Horizontal drawing coordinates

When a label, line, box or polyline uses `xloc.bar_index`, each supplied
horizontal coordinate must lie between `bar_index - 10000` and
`bar_index + 500`, inclusive, on the bar that creates or updates it.
An out-of-range index stops execution with an `Unsupported` runtime error.
A missing coordinate (`na`) is allowed. The range does not apply to
`xloc.bar_time` timestamps or to a free-standing `chart.point`.

Creating a drawing checks both endpoints of lines and boxes and every
available polyline vertex. `line.copy()`, `box.copy()` and `label.copy()` are
not checked: the copy keeps coordinates that were checked when they were
written, however far back they lie by now. Replacing a polyline's points or
switching its anchor to bar indices checks the entire array, charging one
extra work unit per element. A setter that replaces only one endpoint checks
only that endpoint.
Older drawings can remain on the chart as the window moves. A setter that
replaces both coordinates and the anchor checks against the new anchor.
Assigning `xloc` directly rechecks all stored coordinates in index mode.

Programs from earlier compilers write the coordinates of `set_xloc` before or
after its anchor. The VM recognizes the writes of one call and checks the new
coordinates against the new anchor, so they need no recompilation.

### Polyline vertices

A polyline owns a snapshot of its array and each chart point. Setting
`points` takes a new snapshot. Reading `points` returns a separate snapshot,
so editing that array or its vertices does not edit the drawing. Assign
the edited array back to update the drawing and recheck its indices.
Each snapshot consumes heap space and four extra work units per element, so
a loop that reads `pl.points` on every turn copies all points every time.
Read the array once before such a loop. An expression that takes only the
size or a number of one point, such as `pl.points.size()`,
`pl.points.get(i).price` or `pl.points.last().index`, copies nothing.

A `polyline`'s `points` field holds an `array<chart.point>` handle, and
`Value::Ref` crosses the wire as `null` — hosts could not reconstruct the
vertices from the `fields` map alone. The serializer therefore inlines the
dereferenced points under `RunOutcome.drawings.polylines[i].points` — a
`{ index, time, price }` list in array order (`null` for `na`), alongside the
raw fields. **Verified**: `polyline_new_stores_points_array_handle` in
`crates/pinewasm_vm/src/tests.rs`.

### Drawing ids

Each serialized drawing carries an `id`: its registration ordinal, counted
from 0 in creation order with one counter for every drawing kind. It is not a
heap handle, so collections, user objects and `chart.point`s allocated around
a drawing leave no gap in it, and the interpreter and a compiled module report
the same id for the same drawing. An id is never reissued after a delete or an
eviction, and a rolled-back realtime tick issues the same ids again.

For labels, lines, boxes, polylines and linefills, `na(id)` checks whether
the drawing is still live. Deleting it or exceeding the drawing limit makes
all aliases report missing, including earlier values held in history, arrays,
matrices, maps or object fields. Getters return `na`, and setters and repeated
deletes have no effect. Rolling back a live tick restores the live list, so
the previous id works again if that tick alone removed it. A deleted or evicted
drawing keeps its fields while a variable holds it, so its copy is a new live
drawing with the same fields. A copy of an id that was never assigned is `na`
and creates nothing. See "Drawings that are `na`" in
[`language-support.md`](language-support.md).

For two `line` IDs or two `label` IDs, `==` and `!=` compare identity.
An alias names the same drawing. A copy has its own ID even if all its
properties match. If either ID is missing, deleted or evicted, both operators
return `false`. Linked chart modules consult the same live list as `na(id)`.

A member that refers to another object (`line1`, `line2`, `points`) is `null`
in `fields`. A linefill names its two lines under `lineRefs` by their drawing
ids; an entry is `null` when that line was already `na`, deleted or evicted when
the fill was created. Deleting or evicting a line later also removes its
linefills.
**Verified**: `drawing_ids_count_drawings_and_ignore_other_heap_objects`,
`drawing_ids_are_one_sequence_across_kinds`,
`drawing_ids_stay_with_their_drawings_through_delete_and_eviction`,
`linefill_is_deleted_with_its_referenced_line`, and
`realtime_ticks_reissue_the_rolled_back_drawing_id` in
`crates/pinewasm_vm/src/tests.rs`. See
local regression tests.

## Strategies: the broker emulator

A script declares itself a _strategy_ with `strategy("Title", ...)` instead of
`indicator("Title")`. The two are **mutually exclusive** top-level
declarations — a script that declares both is a compile error (`E0240`,
**verified**: `strategy_and_indicator_are_mutually_exclusive` in
`crates/pinewasm_semantics/src/tests.rs`). A duplicate `strategy(...)` is `E0213`.

The full `strategy(...)` parameter surface is accepted and **const-folded** during
semantic analysis into `StrategyInfo` metadata (**verified**:
`strategy_full_param_surface_const_folds`). The compiler threads it
HIR → MIR → CSIL (`ProgramMetadata.strategy`), and the VM surfaces a `strategy`
section in `RunOutcome` for strategy scripts only (`None` for indicators —
**verified**: `indicator_run_has_no_strategy_section`).

### Parameters: honored vs. metadata

The defaults in this table are PineWASM's own choices.

| Parameter                 | Default     | Status                                                                                                                 |
| ------------------------- | ----------- | ---------------------------------------------------------------------------------------------------------------------- |
| `initial_capital`         | `1_000_000` | **honored** — seeds the equity series                                                                                  |
| `default_qty_type`        | `"fixed"`   | honored (order sizing) — assumed enum `{fixed, cash, percent_of_equity}`                                               |
| `default_qty_value`       | `1.0`       | honored (order sizing)                                                                                                 |
| `commission_type`         | `"percent"` | honored — assumed enum `{percent, cash_per_contract, cash_per_order}`                                                  |
| `commission_value`        | `0.0`       | honored                                                                                                                |
| `slippage`                | `0`         | honored (ticks of adverse fill)                                                                                        |
| `pyramiding`              | `1`         | honored (concurrent-entry cap; `0` also allows one entry)                                                              |
| `process_orders_on_close` | `false`     | honored (same-bar-close fills)                                                                                         |
| `calc_on_every_tick`      | `false`     | honored on live ticks — `true` runs the strategy on every tick of a live bar, `false` only on its closing tick         |
| `calc_on_order_fills`     | `false`     | also runs the strategy on each tick that fills one or more orders (interpreter only)                                    |
| `currency`                | `"NONE"`    | honored with host rates — the account currency; amounts convert at 1 to 1 without a rate (interpreter only)            |
| `margin_long`             | `100.0`     | honored — percentage of a long position's value that equity must cover; `0` turns the check off                        |
| `margin_short`            | `100.0`     | honored — the same for short positions                                                                                 |
| `use_bar_magnifier`       | `false`     | honored on historical bars that have lower bars — see [bar magnifier](#bar-magnifier) (interpreter only)               |
| `fill_orders_on_standard_ohlc` | `false` | honored when the host supplies `standardOhlc` ([actual prices for orders](#actual-prices-for-orders))                  |
| `close_entries_rule`      | `"FIFO"`    | honored — `"FIFO"` closes the oldest entry first, `"ANY"` the entry that the exit names                                |
| `backtest_fill_limits_assumption` | `0` | honored — ticks by which the price must pass a limit before it fills, on historical bars and live ticks                |
| `calc_on_every_history_tick` | `false`  | honored — `true` runs the strategy at the open, high, low and close of each historical bar (interpreter only)          |
| `calc_bars_count`         | `0`         | honored — runs the strategy only on the last bars, this many; `0` runs it on all bars (interpreter only)               |

**Margin is on by default.** With the default of 100, equity must cover the
whole value of a position. This changes trades in two ways:

- An order that opens or adds to a position does not fill if equity cannot
  cover the margin of the whole position. An order that reverses a position can
  still close the old one. Only the part that would open the new position is
  dropped. A market `strategy.entry` is normally rejected as a whole, so the old
  position stays open. It is checked at the last price before the fill, so after
  a price gap it can fill and cause a margin call at once. See
  [Market-entry funding](#market-entry-funding).
- If the price moves against an open position and equity no longer covers its
  margin, a margin call closes part or all of it. The quantity that would cover
  the shortfall is rounded down to whole `syminfo.mincontract` steps. The call
  closes four times that quantity, or one unit if it is zero, but never more
  than the position.

A historical bar is checked at its open, high, low and close, in the order of
the price path, and a live bar at each tick. The margin call closes at the
checked price, before slippage. After a price gap this is the open, not the high
or low. Margin is checked once more after the script has run at a bar's close. A
shortfall found there is closed at the open of the next bar.

For example, a strategy with a capital of 100 sells one unit short at 100. If
the next price is 150, equity is 50 and the margin is 150, so the margin call
closes the trade at 150. With `margin_short = 0` the trade stays open. At 100,
the margin of a long position falls by the same amount as equity, so a falling
price normally causes no margin call. Fees can still cause one. So can rounding,
if the position uses all of the equity. A value of `0` removes both rules for
that direction (**verified**: `margin_defaults_to_100_and_zero_turns_it_off`,
`margin_calls_close_at_the_price_that_was_checked`,
`an_uncovered_reversal_closes_the_old_position_except_for_a_market_entry`).

`calc_on_every_tick` has no effect on historical bars. Orders can still fill on
every live tick when it is `false`. Only the script waits for the closing tick,
unless `calc_on_order_fills` runs it after a fill (**verified**:
`calc_on_every_tick_runs_a_strategy_on_every_live_tick`).

With `calc_on_order_fills = true`, the script runs once on each tick that
fills orders, however many it fills
([execution model](https://www.tradingview.com/pine-script-docs/language/execution-model/)).
The broker keeps the fills. The script rolls back to its bar-open state,
except for `varip`.

If the tick also has a regular calculation, the two are the same run, and it
sees the fills. A regular calculation belongs to the closing tick, to each
historical tick with `calc_on_every_history_tick`, and to each live tick with
`calc_on_every_tick`. So a historical bar whose four ticks all fill orders
runs four times (`a_bar_that_fills_on_all_four_ticks_runs_four_times`,
`a_live_tick_that_fills_an_order_runs_once`).

These fills still add a run:

- A historical fill between two ticks has its own run, before the run of the
  next tick. A bar with such fills can run more than four times (**assumed**,
  `fills_between_ticks_add_runs_on_each_part_of_the_path`). If another order
  fills at the next tick on the same move, there is only the run at that tick
  (`a_move_with_a_fill_at_its_end_runs_once`).
- A market order, an immediate close, or an order whose price is already
  reached, from a run between two ticks, fills at the next tick. If that tick
  has no regular calculation, the script runs once more there. If it has one,
  that calculation sees the fill, and no run is added
  (`an_order_from_a_run_between_ticks_shares_the_closing_run`,
  `a_reached_order_from_a_run_between_ticks_fills_at_the_end_of_the_move`).
- These fills count as fills between two ticks: a reached limit order that
  fills at its limit on the way to a worse tick, an exit that waited for its
  entry, and an order from a run between two ticks that only the end of that
  move reaches (see
  [orders that are already reached](#orders-that-are-already-reached)). So does
  a limit order, not reached when placed, that
  `backtest_fill_limits_assumption` delays until the end of a move. A fill at
  the next bar's open is a fill at that tick.
- An immediate close from a run at a tick, or a fill of
  `process_orders_on_close`, comes after the last calculation of that tick, so
  the script runs once more
  (`an_immediate_close_from_the_shared_closing_run_adds_a_run`,
  `a_fill_of_the_close_pass_adds_a_run_after_the_shared_closing_run`).

On historical bars, a run for a fill between two ticks, or for a fill at a tick
without a regular calculation, sees the whole bar's prices. A regular
calculation sees the prices up to its tick (**assumed** when it is not the
closing tick). A run that only an immediate close causes sees the same prices
as the run that made the close
(`a_run_after_an_immediate_close_keeps_the_prices_of_its_tick`).
Orders from any of these runs can fill only from that point in the price path
onward. Standalone strategy modules refuse `calc_on_order_fills`,
`calc_on_every_history_tick` and `calc_bars_count`. They convert no currencies:
a script with an account `currency` runs only if the data has the same quote
currency.

The enum-like string parameters (`default_qty_type`, `commission_type`) are
validated against the assumed token sets above; an out-of-set token is
`E0219` (**verified**: `strategy_bad_qty_type_token_is_rejected`).
`initial_capital`/`default_qty_value` must be strictly positive (`E0219`,
**verified**: `strategy_negative_initial_capital_is_rejected`). These token
sets and the intrabar limit/stop fill-price ordering are marked **assumed**
until a test pins them.

### Bar magnifier

With `use_bar_magnifier = true`, or with the run option
`strategy.useBarMagnifier`, the broker fills historical orders along the
prices of lower-timeframe bars instead of the chart bar's own four prices.
The app supplies those bars in `requestBars`, under the timeframe that the
[bar magnifier table](https://www.tradingview.com/support/solutions/43000669285-what-is-bar-magnifier-backtesting-mode/)
gives for the chart. Each row holds up to the next one:

| Chart timeframe from | Lower timeframe |
| -------------------- | --------------- |
| `2S`                 | `1S`            |
| `30S`                | `5S`            |
| `1`                  | `10S`           |
| `5`                  | `30S`           |
| `10`                 | `1`             |
| `15`                 | `2`             |
| `30`                 | `5`             |
| `60`                 | `10`            |
| `240`                | `30`            |
| `1D`                 | `60`            |
| `3D`                 | `240`           |
| `1W`                 | `1D`            |

`7D` counts as `1W`, and every month chart uses `1D` (**assumed**). The
setting has no effect on a `1S` chart.

The broker walks the lower bars in order:

- Inside one lower bar the price moves as it does in a chart bar: from the open
  to the nearer extreme, to the other extreme, to the close. When both are
  equally near, the low comes first (**assumed**,
  `the_low_comes_first_when_both_extremes_are_equally_near`).
- Between two lower bars the price jumps. A resting order in the jump fills at
  the new open (**assumed**).
- A lower bar belongs to the chart bar in which it opens. It must open before
  the chart bar closes and before the next one opens. A `1D` bar with session
  hours [closes with its session](#exchange-time-zones-and-sessions), so the
  bars after it do not count. Other lower bars are ignored (**assumed**).
- The lower bars must have the open, high, low and close of the chart bar.
  Prices less than half a `mintick` apart are the same price, and the broker
  then uses the chart's (**assumed**). When orders fill at
  [actual prices](#actual-prices-for-orders), the lower bars must have those
  prices instead (`lower_bars_go_with_the_prices_that_orders_fill_at`).

A bar that has no lower bars, or whose lower bars have other prices, keeps the
default price path. `strategy.barMagnifier` in the result counts both cases, so
an app can tell which part of a backtest was magnified:

```text
barMagnifier: {
    timeframe?,        # the requestBars key; absent when the chart has none
    barsMagnified,     # filled along the lower bars
    barsWithoutData,   # no lower bars
    barsNotMatching,   # lower bars with another open, high, low or close
}
```

Bars that `calc_bars_count` skips are in no count. Neither is a last bar that
realtime ticks run again: its fills then follow the ticks. The section is absent when the
setting is off. A lower bar that is missing from the middle of a chart bar cannot
be noticed when the other bars still have the chart bar's prices.

The setting changes only the broker. The closing calculation sees the same
prices and volume. With `calc_on_every_history_tick` the script runs at each of
the four prices of each lower bar. It then sees the high and low so far, and the
volume of the finished lower bars plus a quarter of the current one for each of
its prices, up to the chart bar's volume (**assumed**). A `1D` chart with 24 hourly bars runs
96 times per bar, so a long replay can reach the instruction limit. A script
that adds orders in most of these runs can reach the
[memory limit](#memory-of-orders) first. With
`calc_on_order_fills`, each lower price counts as a tick, and only the last one
is the closing tick
(`a_fill_at_every_lower_price_runs_the_script_once_each`). A calculation that
only a fill causes sees the whole chart bar, as without the magnifier.

The lower bars need not cover the whole chart. PineWASM sets no limit on their
number: the app decides how far back it sends them. They count toward the VM
memory limit, and each lower bar costs four instructions of the run limit.
Every script accepts them, also with the setting off, and no request can read
them. Realtime ticks are not magnified, and a run with these bars can append
realtime bars.

A standalone strategy module takes no lower bars, so with `use_bar_magnifier = true` it
fills on the default price path. A linked module
leaves a run with lower bars to the interpreter. Without them it runs natively
and returns the same report.

**Verified** by the tests in
`crates/pinewasm_vm/src/tests/vm_session_group/bar_magnifier.rs`, among them
`the_leg_that_the_lower_bars_reach_first_fills`,
`lower_bars_must_have_the_prices_of_the_chart_bar` and
`fills_agree_with_an_independent_walk`, and by
`chart_strategies_leave_lower_bars_to_the_interpreter` in
`crates/pinewasm_aot/tests/differential.rs`.

### `strategy` section of `RunOutcome`

```text
strategy: {
    initial_capital,          # starting equity
    trades: [ { entry_id, entry_bar, entry_price,
                exit_bar, exit_price, qty, comment?, pnl } ],  # pnl net of entry+exit commission
    position: { size, avg_price },   # size signed: +long / -short / 0 flat
    equity: [ f64 per executed bar ],  # initial_capital + realized + open PnL
    net_profit,               # = sum(trade.pnl) = final equity - initial_capital
    open_profit,              # unrealized pnl of the open position
    # plus summary metrics: gross_profit, gross_loss, win_trades,
    # loss_trades, even_trades, closed_trades, max_drawdown, max_runup,
    # avg_trade, max_contracts_held, max_contracts_held_long,
    # max_contracts_held_short.
    # crates/pinewasm_vm/src/lib.rs defines the authoritative StrategyOutcome DTO.
}
```

### Order execution: the broker emulator

The order primitives (`strategy.entry/order/exit/close/close_all/cancel/
cancel_all`) place orders into a per-run **broker** (`pinewasm_broker`)
that fills them against the bar feed. These order effects may appear in a
conditional branch; unlike them, plot-family calls are global-scope-only. Order
calls lower to the `ORDER` opcode (see docs/ir.md). Ordering per bar `N`:

1. **Fill phase 1** (before running `main` on bar `N`): orders placed on bar
   `N-1` are pending; they fill against bar `N`'s OHLC, or along its
   lower bars with the [bar magnifier](#bar-magnifier). Under
   `process_orders_on_close` a market order has normally filled at the close of
   bar `N-1`, so only orders that did not fill there remain. Without a price,
   orders [wait](#bars-and-ticks-without-a-price).
2. Run `main` on bar `N` (which may place new orders and cancel pending ones).
3. **Fill phase 2** (`process_orders_on_close` only): the orders `main` just
   placed fill at bar `N`'s **close**.
4. Record the bar's equity: `initial_capital + realized + open PnL` marked to
   the close, or to the last known price if the close is
   [missing](#bars-and-ticks-without-a-price).

The bar is the chart's own bar, unless the strategy uses
[actual prices](#actual-prices-for-orders).

#### Actual prices for orders

The bars of a Heikin Ashi chart are averages, so nobody could trade at their
prices. [`fill_orders_on_standard_ohlc=true`](https://www.tradingview.com/pine-script-reference/v6/#fun_strategy)
makes a strategy on such a chart fill its orders at the actual prices. The host
supplies them as `MarketData.standardOhlc`: four arrays, `open`, `high`, `low`
and `close`, with one entry for each chart bar. The host override
`strategy.fillOrdersOnStandardOhlc` replaces the script's setting.

- Without `standardOhlc`, orders fill at the chart's bars, and there is no
  message. With the setting off, and for an indicator, the prices have no
  effect.
- The script still sees the chart's bars: `open`, `high`, `low`, `close`,
  their history, `ta.*` and requests do not change. An order price that the
  script takes from a Heikin Ashi bar can therefore already be past the actual
  price, and then the order fills at once.
- All broker work uses the actual prices, not only the fills: the check of
  limits and stops, order sizes in cash or percent, open profit, equity,
  drawdown, run-up, margin and the risk rules (**assumed**).
- Both bars have the same four steps, and each has its own order of high and
  low. A script that runs inside a bar sees step 3 of the chart's bar while the
  broker is at step 3 of the actual bar (**assumed**). A calculation after a
  fill still sees the whole chart bar. In a bar that the
  [bar magnifier](#bar-magnifier) walks, each of the chart bar's four steps
  lasts for a quarter of the lower prices (**assumed**).
- An immediate close fills at the actual price of the current step
  (**assumed**).
- A price can be missing (`null` or `NaN`) only on a bar whose chart `close` is
  missing (**assumed**). Such a bar behaves like a chart bar without prices.
  Any other missing price, an infinite price and an array of another length are
  `MalformedMarketData`, also when the run does not use the prices. A compiled
  chart module declines them in the same way.
- PineWASM does not check the chart type during the run (**assumed**). Supply
  `standardOhlc` only for a Heikin Ashi chart.

For the same rules on live ticks, see
[Realtime tick execution](#realtime-tick-execution). The tests are in
`crates/pinewasm_compiler/tests/standard_ohlc_fills.rs`, among them
`a_script_that_reads_no_price_runs_as_on_the_actual_bars`. The
`chart_strategies_fill_at_standard_prices_like_the_interpreter` test in
`crates/pinewasm_aot/tests/differential.rs` holds compiled chart modules to the
same results.

#### Fill-rule assumptions table

Each rule states PineWASM's implemented behavior and is pinned by a
value-asserting test in `crates/pinewasm_vm/src/tests.rs`. A row that no test pins is marked **assumed**.
In a bar that the [bar magnifier](#bar-magnifier) walks, the limit and stop rules
apply to each lower bar in turn. A market order that the closing calculation places still fills at a chart bar's open or close. One placed during a bar, with `calc_on_every_history_tick` or `calc_on_order_fills`, fills at the next price of the path.

| Order type                        | Trigger                    | Fill price                                                                                                                               | Status                                                                                                                                 |
| --------------------------------- | -------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------- |
| Market                            | first known price          | bar `open` (or `close` under `process_orders_on_close`)                                                                                  | verified (`market_entry_fills_next_bar_open`)                                                                                          |
| Buy limit                         | `low <= limit`             | `min(open, limit)` — no wait if the open already satisfies it                                                                            | verified (`limit_fills_when_touched_and_not_when_untouched`)                                                                           |
| Sell limit                        | `high >= limit`            | `max(open, limit)`                                                                                                                       | verified (mirror of the buy case)                                                                                                      |
| Buy stop                          | `high >= stop`             | `max(open, stop)`                                                                                                                        | verified (`stop_fills_when_price_trades_through`)                                                                                      |
| Sell stop                         | `low <= stop`              | `min(open, stop)`                                                                                                                        | verified (mirror)                                                                                                                      |
| Exit bracket (both legs)          | either leg's price touched | the leg the assumed intrabar path reaches first                                                                                          | verified (`exit_bracket_profit_and_loss_legs`, `both_legs_touched_same_bar_uses_open_proximity_path`)                                  |
| Both limit **and** stop, same bar | both touched               | intrabar path `open→high→low→close` when the open is nearer the high than the low, else `open→low→high→close`; whichever level the path reaches first | **assumed** — the single-order tie ordering is a PineWASM design choice; pinned by `both_legs_touched_same_bar_uses_open_proximity_path`, `the_high_comes_first_only_if_the_open_is_nearer_to_it` |

#### Order of the fills on one move

Several orders can fill while the price moves from one point of the path to the
next. They fill in the order in which the price reaches them, so a limit at 103
fills before one at 106 on the way up. Orders at the same price fill in the order
in which they were created. A call that changes a waiting order does not move it
to the end. An order that was cancelled and placed again is a new one
(**assumed**; tests: `orders_of_one_move_fill_as_the_price_reaches_them`,
`orders_at_one_price_fill_in_the_order_of_their_creation`).

#### Order prices and the tick grid

Every price that an order fills at or waits for is a whole number of ticks, like
the market prices the broker compares it with. A market price equal to the level
reaches it, unless `backtest_fill_limits_assumption` asks for more ticks.

- `profit`, `loss` and `trail_points` count ticks from the entry price of each
  trade, and `trail_offset` counts ticks from the best price that the trailing
  stop has recorded.
  With a tick of 0.1, an entry at 10.2 and `profit=3`, a bar with a high of 10.5
  fills the exit (**verified**: `an_exit_distance_in_ticks_fills_on_an_exact_touch`,
  `a_trailing_stop_fills_on_an_exact_touch`,
  `an_exit_for_later_lots_fills_each_on_an_exact_touch`).
- A level between two ticks goes to the one that is harder to reach. A take
  profit and a trail activation go up for a long and down for a short. A stop
  loss goes down for a long and up for a short. `trail_offset` counts only whole
  ticks, so `2.8` is an offset of 2 ticks. With a tick of
  0.25, an entry at 100 and `profit=2.3`, the exit is at 100.75 (**assumed**;
  pinned by `an_exit_distance_between_ticks_ends_at_the_harder_tick` and
  `a_trail_price_between_ticks_waits_for_the_harder_tick`).
- A missing or `na` `trail_offset` counts as 0. With an offset of 0 the exit
  fills at the activation level when the price reaches it, or at a better open.
  The compiler still rejects a call whose only level is a trail without a
  `trail_offset`. A negative offset turns the trail off (**assumed**;
  `a_trail_without_an_offset_fills_at_its_activation_level`).
- A written `limit`, `stop` or `trail_price` follows the same rule. The float
  error of a calculation such as `close + 3 * syminfo.mintick` does not move it
  to another tick (**verified**: `a_trail_price_activates_on_an_exact_touch`).
- `backtest_fill_limits_assumption` counts whole ticks past the limit. A price
  exactly that far past it fills the order, at the limit (**verified**:
  `limit_verification_counts_whole_ticks_from_the_limit`).
- `strategy.margin_liquidation_price` is also a whole number of ticks. A price
  between two ticks goes down for a long and up for a short. Float error does not
  move it to another tick (**verified**:
  `a_margin_liquidation_price_on_a_tick_stays_on_it`).

#### Bars and ticks without a price

A price is missing if it is `na` or not finite. The Pine manual says that a
market order executes on the
[next available tick](https://www.tradingview.com/pine-script-docs/concepts/strategies/#orders-and-trades).
It does not describe a bar without prices. PineWASM reads a missing price as
a tick that did not happen, so every rule here is **assumed**. The named tests
are in
[`missing_prices.rs`](../crates/pinewasm_vm/src/tests/vm_session_group/missing_prices.rs).

- Orders of every kind stay in the book and fill at the next known price that
  allows it. This includes `strategy.entry`, `strategy.order`, reversals,
  `strategy.close` and `strategy.close_all`
  (`a_waiting_entry_fills_at_the_next_price`,
  `a_waiting_close_fills_at_the_next_price`,
  `live_ticks_without_a_price_fill_nothing`). A waiting entry is an ordinary
  pending order: it holds a pyramiding slot and can be cancelled. A repeated
  `strategy.entry` with its `id` changes it, as it does for a waiting limit
  order (`a_waiting_order_can_be_cancelled_and_replaced`,
  `a_repeated_entry_changes_the_order_that_waits_for_a_price`). An active trail keeps its
  best price, also when the script repeats the exit on that bar
  (`a_repeated_trailing_exit_waits_over_a_missing_price`).
- With `process_orders_on_close` or `immediately = true`, an order that finds
  no price waits in the same way (`a_close_pass_without_a_price_waits`). It then
  fills at the next known price, which is normally the next bar's open and not
  its close (`an_order_of_a_close_pass_waits_for_the_next_open`).
- If only some prices of a bar are missing, the path visits the known ones. It
  crosses the levels between two known prices (`the_path_crosses_a_missing_price`).
  Without an open, the path is low, high, close. The low is then the first
  tick of the bar, and an order that is reached there fills at the low
  (`a_bar_without_an_open_starts_at_its_low`).
- The [bar magnifier](#bar-magnifier) does not walk the lower bars of a chart
  bar with a missing price, because their prices are not those of the chart bar.
  Such a bar keeps the path above and counts in `barsNotMatching`
  (`a_bar_with_a_missing_price_is_not_magnified`).
- The open position keeps its value at the last known price, in
  `strategy.equity`, `strategy.openprofit`, the equity and margin lanes and the
  final results (`an_open_position_keeps_its_last_value`). If only the close is
  missing, that price is the high or low that the path visits last. A trading
  day that ends on such a bar is a winning or losing day by that price
  (`a_bar_without_a_close_is_valued_at_its_last_known_price`,
  `a_day_without_a_close_ends_at_its_last_known_price`).
- For `strategy.risk.max_intraday_loss` and `strategy.risk.max_cons_loss_days`,
  a trading day starts at its first known price. A move from the last price of
  the day before is no loss of the new day
  (`a_loss_rule_starts_a_day_at_its_first_known_price`,
  `a_live_day_starts_at_its_first_known_tick`). A day without any price is
  neither a winning nor a losing day, so it does not change the count of losing
  days (`a_day_without_a_price_does_not_end_a_row_of_losing_days`).
- A missing price makes no margin call. A liquidation that the last close
  queued waits for the next price (`a_queued_margin_close_waits_for_a_price` in
  `crates/pinewasm_broker/src/broker.rs`).
- A `strategy.risk.*` rule that halts trading at a missing price cancels the
  orders at once. Its closing order waits for the next price and fills there
  before any other order (`a_risk_halt_closes_at_the_next_price`, and
  `a_waiting_risk_close_fills_before_a_new_order` in the broker tests).
- A `percent_of_equity` entry is sized at the last known price, or at its fill
  if no price is known yet (`a_percent_entry_uses_the_last_known_price`).

The script still runs on these bars and ticks as it does on any other.

#### Position, trades, equity, and the honored params

- **Position** is a FIFO stack of lots; `size` is the signed sum, `avg_price`
  the abs-quantity-weighted mean entry (**verified**:
  `unequal_quantity_lots_weight_avg_price_by_absolute_quantity`, which pins
  the quantity weighting across unequal pyramided lots).
- A **reversing** `strategy.entry` (opposite the open position) adds the open
  size to the order, so it fully closes the opposite and opens the new
  direction (**verified**: `reversing_entry_closes_opposite_and_opens_new`). A
  basic `strategy.order` instead applies its requested quantity first to the
  opposite position and opens only any remainder in the new direction
  (**verified**:
  `strategy_order_ignores_pyramiding_and_splits_reversal_quantity`).
- An **exit/close** is reduce-only — it never flips past flat.
- **Pyramiding** caps concurrent same-direction `strategy.entry` lots at
  `max(1, pyramiding)`; values `0` and `1` therefore allow one lot, while `2`
  allows two. The over-cap entry is dropped (**verified**:
  `pyramiding_zero_and_one_allow_one_entry_while_two_allows_two`).
  A waiting entry takes a place too, until it fills or is cancelled
  (**verified**: `prior_execution_pending_entry_reserves_pyramiding_capacity`).
  `strategy.cancel` and `strategy.cancel_all` free the place at once. A script
  can therefore cancel its waiting entry and place it again in the same
  calculation, on every bar or tick (**verified**:
  `an_entry_that_is_cancelled_and_placed_again_on_every_bar_stays_in_the_book`,
  `only_the_cancelled_order_gives_its_place_back`,
  `every_run_of_a_bar_can_cancel_and_place_the_entry`,
  `live_ticks_can_cancel_and_place_the_entry`). An open trade keeps its place
  (**verified**: `a_cancel_does_not_give_back_the_place_of_an_open_trade`).
  Other changes free a place for an entry with `limit` or `stop` only when the
  next calculation begins. An example is a close with `immediately = true`.
  Another is a call that turns the waiting entry to the other direction, or
  into a `strategy.order` with the same id. Until then, such an entry in the
  same calculation is dropped without a message. To use the place at once,
  cancel the waiting entry instead of changing it. A market entry uses the
  count at the time of its call (**verified**:
  `a_place_that_is_freed_without_a_cancel_is_free_in_the_next_run`). The tests
  for cancelled entries are in
  `crates/pinewasm_vm/src/tests/strategy_cancelled_entries.rs`.
  `strategy.order` ignores this cap (**verified**:
  `strategy_order_ignores_pyramiding_and_splits_reversal_quantity`).
- **`strategy.order` with an id in use.** If an unfilled `strategy.order` or
  `strategy.entry` order has the same id, the call replaces that order, on the
  same bar or a later one. The new call sets the whole order, such as its
  direction, quantity and prices. Only an activated stop-limit order can stay
  activated, as described below. Three stop orders with one id on three bars
  leave one order, with the values of the last call. Once the order has
  filled, the same id places a new order. A call with a quantity of zero or
  less does nothing, so the earlier order stays. Replacing on the same bar is
  **verified** (`entry_order_cross_command_modification_preserves_unrelated_ids`);
  the rest is **assumed**.
- **Quantity steps.** The broker rounds a partial order down to whole
  `syminfo.mincontract` steps. An exit with no size or with 100 percent
  takes the entire available quantity of each matching lot. Earlier exits
  keep their reservations. Once all lots close, the position is exactly
  zero and a script waiting for a flat position can enter again.
  At a step of `0.00000001`, exits for 70 and 30 percent of `3.01419100`
  together close the lot. Two 50 percent exits on an odd number of steps
  leave one step open.
  The broker adds filled quantities in steps to limit rounding across
  lots and partial fills. At 2^51 steps or more, converting a quantity
  back to a step count can lose half a step. The broker then falls back
  to the floating-point quantity. See the
  [broker tests](../crates/pinewasm_broker/tests/whole_lot_closes.rs)
  and `full_exit_of_a_fractional_lot_allows_the_next_entry` in the
  [VM tests](../crates/pinewasm_vm/src/tests.rs).
- **Slippage** (`slippage` ticks × `mintick`) is applied adversely to every
  fill; **commission** (`percent` / `cash_per_contract` / `cash_per_order`) is
  charged on every fill. A closed trade's `pnl` is net of **both** its entry and
  exit commission, so `sum(trade.pnl)` equals the equity delta and
  `net_profit == final equity − initial_capital`. The opening commission reduces
  equity immediately at entry; its per-unit share is carried on the lot and
  attributed to each closing trade's `pnl` (**verified**:
  `commission_and_slippage_are_exact`).
- **Equity** is sampled once per bar at the close (**verified**:
  `equity_series_is_exact_over_a_feed`). A
  [missing close](#bars-and-ticks-without-a-price) keeps the last known price.
- `default_qty_type`/`default_qty_value` resolve an omitted `qty`
  (`fixed`/`cash`/`percent_of_equity`).

**Supported order management and realtime behavior:**

- `strategy.close(id, qty/qty_percent)` reduces only entries with the matching
  ID, including partial closes. `strategy.exit(..., from_entry=id)` creates
  per-trade exit children for matching entries and applies per-call quantity
  reservations, so independently reserved partial exits remain live after an
  earlier partial fill (**verified**:
  `strategy_close_closes_a_named_entry_with_partial_qty`,
  `separately_reserved_partial_exits_survive_each_others_fills`).
- A `strategy.exit` call with `from_entry` creates, changes or removes only the
  exits of the trades and the waiting entries it names. A call that names none
  of them does nothing, as the
  [Pine manual](https://www.tradingview.com/pine-script-docs/concepts/strategies/#strategyexit)
  says. So one exit id can serve a long and a short entry, with both calls on
  every bar. A call without `from_entry` applies to all open trades, and to the
  entries that fill before the position closes. An entry that reverses the
  position or fills after it has closed does not get that exit.
  `strategy.cancel` with an exit id removes the exits of every entry
  (**verified**:
  `one_exit_id_serves_a_long_and_a_short_entry`,
  `exits_wait_for_the_entry_they_name`,
  `an_unnamed_exit_still_serves_later_entries`,
  `cancel_removes_a_shared_exit_from_every_entry`). The manual does not
  describe these cases, so they are **assumed**:
  - A call with `from_entry` stays in force while an open trade or an unfilled
    order of that entry exists. An order of the entry that is placed later gets
    the exit too. Once no trade and no order is left, the exit is gone. A later
    entry with the same id then needs a new call
    (`a_named_exit_also_serves_an_order_of_its_entry_placed_after_the_call`,
    `a_named_exit_ends_with_the_last_trade_and_order_of_its_entry`). An order
    with the same id in the other direction does not get the exit either, whether
    it reverses the position or takes the place of a waiting order
    (`a_named_exit_does_not_pass_to_an_order_that_reverses_its_entry`,
    `a_named_exit_ends_when_its_waiting_entry_changes_direction`).
  - When an entry fills, the exits that name it take their quantity first, and
    then the exits without `from_entry`. Within each of the two groups, the exit
    that was called first comes first. A repeated call keeps its place
    (`an_entry_goes_to_the_exits_that_name_it_first`,
    `waiting_exits_reserve_by_kind_and_first_call`). On a trade that is already
    open, a new exit gets what the earlier ones have left.
  - An exit fills once for each entry order. After it has filled, the same call
    does not close another part of that entry, with `qty`, with `qty_percent` or
    without a size, also after `strategy.cancel` with the exit id. An exit with
    another id can, and a new entry gets the exit again
    (`an_exit_that_has_filled_does_not_close_another_part`).
  - Trades that are open together and share an exit id each keep the exit of
    the last call that names them (`two_trades_keep_their_own_exit`).
  - When calls with and without `from_entry` share an exit id, the last call
    that reaches a trade decides
    (`calls_with_and_without_from_entry_share_an_id`). A waiting entry keeps
    the exit that names it if a later call without `from_entry` ends before the
    entry fills (`a_named_exit_outlives_a_later_call_that_ends_first`).
  - A named call without a usable price or size removes the exit of its own
    entries only
    (`a_named_call_without_an_order_removes_only_its_own_exit`).
  - Calls for two entries are two commands in an `oca_name` group, also with
    one exit id: a fill of one reduces the other
    (`calls_for_two_entries_share_a_named_oca_group`).

- **Exits with `close_entries_rule`.** With the default `"FIFO"`, every fill
  closes the oldest trades first, also when its call names a newer entry. The
  waiting exits belong to the filled entry orders and not to the trades. An exit
  fill uses up the quantity of its own entry order. The exits of the other entry
  orders keep waiting, also if their trade is closed. For example, a script buys
  one contract each for `A` at 100, for `B` at 99.5 and again for `A` at 99. The
  exits are 4 above the price of each `A` and 3 above the price of `B`. The exit
  of `B` at 102.5 closes the trade from 100. The exit of the second `A` at 103
  closes the trade from 99.5. The trade from 99 stays open until the exit of the
  first `A` at 104. All of this is **assumed**:
  - `strategy.close(id)` uses up the entry orders with that id, oldest first. An
    order without an entry uses up all entry orders, oldest first. Examples are a
    `strategy.order` in the other direction and a margin call.
  - With `"ANY"`, each exit and each `strategy.close(id)` closes the trades of
    its own entry.
  - `strategy.close_all` lists the closed trades by age with `"FIFO"`. With
    `"ANY"` it lists them by entry id in alphabetical order, and by age for one
    id.

  Tests: `an_exit_waits_for_its_own_entry_while_the_oldest_trade_closes`,
  `exits_follow_their_entries_with_process_orders_on_close`,
  `extra_calculations_keep_the_exits_of_each_entry`,
  `other_closing_orders_take_from_the_exits_of_an_entry`,
  `exits_of_parts_close_parts_of_the_oldest_trade`,
  `a_margin_call_takes_from_the_exit_of_the_oldest_entry`,
  `close_all_lists_the_trades_by_entry_id_with_any` in
  `crates/pinewasm_vm/src/tests/strategy_order_rules.rs`.
- `strategy.entry`/`strategy.order` support `strategy.oca.none`, `.cancel`, and
  `.reduce`; exit brackets use OCA-reduce behavior and accept named OCA groups
  (**verified**: `strategy_oca_cancel_none_and_reduce_apply_to_entry_order_groups`,
  `strategy_exit_named_oca_group_keeps_same_tick_peer_executable`).
- A `strategy.entry`/`strategy.order` carrying both `stop` and `limit` is a
  stop-limit order: crossing the stop activates a limit that can fill later on
  the same bar or a subsequent bar (**verified**:
  `stop_limit_activates_before_limit_and_persists_across_bars`).
  When a repeated call changes a waiting order, an activated order stays
  activated while its stop and its limit are the same. With another stop or
  limit, the stop must be reached again. Of several calls in one calculation, the last
  one decides. So the order starts again when a calculation leaves it with
  other prices. `strategy.cancel` and a call
  in the other direction always start it again (**assumed**; tests:
  `a_repeated_stop_limit_order_stays_activated`,
  `a_changed_limit_must_reach_the_stop_again`,
  `a_changed_or_new_stop_limit_order_must_reach_its_stop`).
- `strategy.entry` with the id of a waiting order changes that order, as
  `strategy.order` does, whatever `pyramiding` is. So no two unfilled orders
  share an id (**assumed**; tests:
  `a_repeated_entry_changes_its_order_below_the_pyramiding_limit`,
  `a_repeated_stop_limit_entry_is_one_order_whatever_pyramiding_is`,
  `an_entry_call_changes_the_waiting_order_with_its_id`).
- `strategy.exit` supports trailing exits using `trail_price` or `trail_points`
  for activation plus `trail_offset` for the ratcheting stop. For their levels, see
  [Order prices and the tick grid](#order-prices-and-the-tick-grid) (**verified**:
  `strategy_exit_uses_profit_loss_and_trailing_comments_and_alerts`,
  `strategy_short_trailing_exit_ratchets_across_bars`). An open that jumps in
  the direction of the position moves the stop too, before the rest of the bar
  counts (**verified**: `a_favorable_gap_moves_a_trailing_stop`,
  `an_open_beyond_the_best_price_moves_the_trail`).
- A repeated `strategy.exit` call with the same id changes the waiting exits of
  the entries it applies to, so a script can make the call on every bar. A
  trail that is active stays active and keeps its best price if `trail_price` and
  `trail_points` are the same. Each trade has its own trail (**verified**:
  `a_repeated_trailing_exit_keeps_its_best_price`,
  `each_trade_keeps_its_own_trail`). The
  [Pine reference](https://www.tradingview.com/pine-script-reference/v6/#fun_strategy.exit)
  says that such a call modifies the order. It does not describe these cases,
  so they are **assumed**:
  - A new `trail_offset` counts from the best price so far
    (`a_new_offset_keeps_the_best_price`).
  - A new `trail_price` or `trail_points` starts a new trail, also when its
    level stays the same (`a_new_level_starts_a_new_trail`).
  - A new trail is active at once if the close of the bar has reached its level.
    Its best price is then that close.
  - The trail ends when a calculation of the script leaves the exit without
    one, for example with an `na` level. A later call starts a new trail
    (`a_trail_starts_again_after_a_call_without_one`).
  - Of several calls with one id in a calculation, the last one that reaches
    the trade decides. If it has a trail, the best price is kept, whatever the
    earlier calls said. A call for another entry does not count
    (`the_last_exit_call_of_a_calculation_decides_about_the_trail`).

  `strategy.cancel`, `strategy.cancel_all` and a fill also end the trail, and
  another exit id has its own (`a_cancelled_trail_starts_again`,
  `a_filled_partial_exit_does_not_pass_its_trail_on`).
- Strategies run through the realtime rollback model while the broker's orders,
  fills, and position persist across ticks. Both one-shot runs and incremental
  sessions execute against appended realtime bars (**verified**:
  `strategy_with_realtime_ticks_executes_against_the_appended_feed`,
  `incremental_session_preserves_strategy_orders_and_fills_across_requests`).
  A tick that re-runs the last committed bar is the exception: it starts the
  broker from that bar's start as well, because the committed run of the bar
  has already filled its orders, placed new ones, counted its fills against
  the `strategy.risk.*` rules and sampled its equity, and may have tripped a
  risk halt or a margin call. The re-run replaces that run, so the bar is
  applied once (a halt or margin call stays only if the re-run trips it
  again), and a re-run commits what appending the bar with the same ticks
  commits, with two exceptions. An order that depends on a `varip` value sees
  the replaced run counted too. With currency conversion, the re-run uses the
  bar's own rate, as the batch run does, where an appended bar uses the last
  rate before it. The replaced run's order-fill alerts go with it, so an
  alert in an earlier result of a session can be missing from, or differ in,
  the next one. Like an appended bar, the re-run fills the
  orders pending from the previous bar at its first tick's price, and a new
  risk session that the bar opens starts at that tick. A batch run fills them
  at the bar's open, so a re-run commits the batch outcome when its ticks are
  at the bar's own prices and its first tick is at the open. A bar that the
  [bar magnifier](#bar-magnifier) filled along its lower bars can differ, because
  ticks are not magnified. A risk session
  the re-run bar opens counts the previous day once, at the re-run's open,
  and the replaced run's day is not counted. Later ticks on
  the re-run bar keep the broker's state, as on any realtime bar. A re-run
  that ends on a forming tick leaves the bar open again, as an appended bar
  is before its closing tick: `open_profit` marks the open position at that
  tick's close, or its [actual close](#actual-prices-for-orders) when orders
  fill at actual prices, after the fills of the re-run's ticks so far, and
  the equity and margin lanes hold no entry for the bar until its closing
  tick. The replaced run's entries for the bar are gone, in a one-shot run as
  in a session
  (**verified**: the tests in
  `crates/pinewasm_vm/src/tests/vm_session_group/strategy_rerun.rs`, among
  them `a_rerun_that_begins_a_new_risk_session_counts_the_previous_losing_day_once`,
  `a_rerun_that_ends_on_a_forming_tick_marks_open_profit_at_that_tick`,
  `a_rerun_keeps_the_varip_values_of_the_run_it_replaces`,
  `a_rerun_replaces_the_fill_alerts_of_the_bar` and
  `a_rerun_that_evicts_closed_trades_and_adds_fill_alerts_matches_appending`;
  `a_bar_start_checkpoint_restores_the_whole_broker`,
  `a_bar_start_checkpoint_undoes_a_halt_and_a_margin_call`,
  `a_bar_start_checkpoint_restores_rows_evicted_from_the_retention_window`,
  `a_bar_start_checkpoint_keeps_the_count_of_the_fill_alerts` and
  `a_bar_start_checkpoint_restores_a_lane_shorter_than_its_bar`
  in `crates/pinewasm_broker/src/broker.rs`).

Indicators, including `request.security`, also run in realtime. A tick
invalidates the back-mapped values of the earlier feed. On the first live
read of a same-feed request, the VM groups the chart bars and runs the
requested expression through the last bucket. It keeps the aggregate from
before the last chart bar and the indicator state from before the last
requested bar. Each later read updates that chart bar and any appended
bars, including bars the script skipped. A replacement tick therefore
changes the forming bucket without adding a second observation
(`live_security_updates_match_fresh_runs_at_every_tick`,
`three_requested_emas_finish_ten_thousand_live_ticks_at_default_limits`).

The first supplied trading day can regroup the history. A complete host
request feed or requested close-time lane keeps the full rebuild path.
All replayed work counts against both instruction limits. The VM charges
for the retained state and reuses the memory reservation of each dropped
memo, including when a later read needs a longer series
(`live_ticks_reuse_the_memory_of_the_memos_they_drop`,
`each_memo_is_charged_once_and_then_only_for_growth`).

A market order placed on a historical tick normally fills at the next
available tick. For example, an order placed at a bar's low fills at
the close if that is the next price on the replay path. A
[missing price](#bars-and-ticks-without-a-price) does not count as a
tick. Resting stops and limits can still fill between the two prices. A
market order created by recalculation at such a crossing can fill at the
endpoint of that move. An opening gap starts at the new open. Immediate
closes and close-tick processing keep their own fill rules. A limit, stop or
trailing order whose price is already reached when it is placed also waits for
the next tick (see [below](#orders-that-are-already-reached)).

With `calc_on_every_history_tick`, a regular historical execution of
`request.security` uses chart prices and volume through the current tick.
It cannot see a later tick or chart bar, even if the current request was
first evaluated earlier in the run. With `calc_on_order_fills`, a fill at a
tick shares that tick's execution and its prices. A fill between two ticks
has its own execution, which sees the whole bar's prices. The VM discards
cached request results between executions. A long replay can reach the instruction
limit because each execution rebuilds the requested series
(`each_history_tick_sees_the_request_through_that_tick`,
`a_historical_request_cannot_trade_on_a_later_tick`,
`a_fill_on_a_history_tick_shares_that_ticks_request_snapshot`).

A complete `requestBars` feed or a `requestData` result supplied once per
chart bar has no intrabar prices to replay. (The lower bars of the
[bar magnifier](#bar-magnifier) are not such a feed.) Reading either through
`request.security` during historical tick replay stops with `Unsupported`.
A `requestTimeClose` lane can set the publication clock while prices still
come from the chart. Unused feeds, missing selectors and other `request.*`
calls keep their previous behavior
(`complete_host_prices_cannot_supply_the_ticks_of_a_request`,
`historical_replay_rejects_only_host_prices_that_are_read`).

`time(timeframe)` and `time_close(timeframe)` keep their per-timeframe bucket
memo across ticks instead. A tick that appends a bar groups only that bar onto
the memo, because appending never moves an earlier bar's bucket, and a tick
that re-runs a bar reads the memo unchanged. The memo therefore matches a
regroup of the session's current feed, and apart from the exception below, an
appended bar reports what one run over the same bars reports and adds the
same charge however long the session runs (**verified**:
`incremental_session_reports_the_forming_bar_on_every_tick`,
`one_shot_realtime_appended_bars_match_the_batch_run`,
`a_session_streamed_to_its_bar_limit_charges_every_appended_bar_alike`,
`appending_one_bar_at_a_time_matches_a_full_regroup_of_each_feed_state`). The
memo applies the grouping rule of the resample's `bucket_index` kernel one
appended bar at a time instead of calling that Aeneas-extractable kernel, so
differential tests against the full resample (`resample::bucket_opens_tests`),
not the extracted kernel, hold the two groupings equal.

The shipped `ta.median` and `ta.percentile_*` arms select the ranks they read
(`select_total`, `select_pair_total` in `crates/pinewasm_ta/src/arena.rs`)
instead of sorting the window. Aeneas does not extract those selection
functions; it extracts each arm's sorted twin (`median_arm_generic`,
`percentile_linear_interpolation_arm_generic`,
`percentile_nearest_rank_arm_generic`, built on `sort_total_generic`).
Rust tests, not the extraction, hold the two equal: they check that the
selected cell matches the sorted window's cell bit for bit at every rank the
arms read (`select_total_matches_sorted_cell_at_every_rank`,
`select_pair_total_matches_sorted_cells_at_both_ranks`,
`rank_selection_arms_match_the_sorted_arms_bit_for_bit`).

A feed supplied without a `tradingDay` lane stays without one while its ticks
omit `tradingDay`. The appended bar's `time_tradingday` is still derived from
its own time, and calendar (`W`/`M`) buckets keep dating each bar as one run
over the same bars does. So weekly and monthly bucket times,
including the ones `bars_back` reads for history bars, equal the batch values
on every tick, also on a symbol whose bars open and close on different
exchange dates, such as daily bars stamped 00:00 UTC on a `UTC-5` symbol, and
across weekend session gaps and forming bars (**verified**:
`the_first_append_keeps_calendar_buckets_on_the_batch_grouping`,
`streamed_daily_bars_across_week_and_month_boundaries_match_the_batch_run`).

The remaining exception is a tick that brings a `tradingDay` to a feed whose
history has none. That append materializes the lane for the history from each
bar's open date (the value `time_tradingday` reports), so the tick's exact
session day is kept, and regroups the calendar memos once over the whole feed
(`a_tick_that_brings_a_trading_day_materializes_the_lane`). A host that sends
`tradingDay` on ticks should send it for the history too.

#### Orders that are already reached

A limit, stop or trailing order can have a price that is already reached at
the tick whose run places or changes it. It does not fill on that tick, except
with `process_orders_on_close`, which asks for a fill on the same closing tick
(`the_close_pass_fills_a_reached_order_on_its_own_tick`). Like a market order,
it fills at the
[next available tick](https://www.tradingview.com/pine-script-docs/concepts/strategies/#orders-and-trades)
and shares the run of that tick (`a_reached_order_fills_on_the_next_tick`,
`only_reached_orders_run_four_times_a_bar`). With default settings that tick is
the next bar's open.

- A limit order never fills worse than its limit. If the next tick of the same
  bar is worse, the order fills at the limit on the way there (**assumed**,
  `a_reached_limit_never_fills_worse_than_its_limit`).
- A reached stop order fills at the next tick of the same bar, with slippage.
  The reached stop of a stop-limit order activates its limit order at once,
  which then follows the rule above.
- No path is known between two bars, two live ticks, or two lower bars of the
  [bar magnifier](#bar-magnifier). There the order is judged again at the new
  price. A limit, stop or stop-limit order that is not reached
  there rests until the price comes back
  (`a_reached_stop_rests_if_a_gap_takes_the_price_back`).
- `strategy.exit` follows the same rules. A trailing stop is reached if its stop
  level is, for example with `trail_offset=0`. If several legs are reached, the
  limit comes first
  (`an_exit_that_is_reached_when_placed_waits_for_the_next_tick`).
- An order from a run between two ticks is judged at the price of the fill that
  caused the run. If the end of that move is worse than a reached limit, the
  order rests from there on (**assumed**). If the same `strategy.exit` also has
  a reached stop or trailing stop, that one fills at the end of the move
  (**assumed**,
  `a_reached_stop_fills_at_the_end_of_the_move_beside_a_reached_limit`).
- An order from a run between two ticks that is not reached at that price does
  not fill on the rest of the move. If the end of the move reaches it, it fills
  when the next move starts, and that fill has its own run. After the last move
  of a bar, it is judged at the next open (**assumed**,
  `an_order_reached_only_at_the_end_of_a_move_fills_with_the_next_move`).
- An exit that waited for its entry was placed earlier. If the entry fills at a
  tick and the exit is already reached at the entry's price, the exit fills at
  that price on the same tick (**assumed**). If the entry fills between two
  ticks, a reached exit fills when the next move starts, so at the price of the
  next tick, or at the next open after the last move of a bar
  (`an_exit_that_waited_for_an_entry_between_ticks_fills_with_the_next_move`).
  An exit that the run at the entry's fill calls again counts as placed by that
  run, also with the same values
  (`an_exit_that_waited_for_its_entry_can_fill_with_it`).
- `backtest_fill_limits_assumption` decides whether a limit is reached. A fill
  still records the limit as its price.
- If the next price of the bar is [missing](#bars-and-ticks-without-a-price),
  the order waits for the next known one. The move there starts at the last
  known price, where the order was placed. So a reached stop fills at the next
  known price, and a reached limit fills there or on the way (**assumed**,
  `a_reached_order_waits_when_the_next_price_is_missing`).

### The `strategy.*` read surface

The broker state is readable back into the script through the `strategy.*`
getter series — the position (`strategy.position_size`/`position_avg_price`/
`position_entry_name`), money and margin (`strategy.equity`/`openprofit`/
`netprofit`/`grossprofit`/`grossloss`, `strategy.initial_capital`,
`strategy.margin_liquidation_price`, `strategy.opentrades.capital_held`), trade
counts and retention (`strategy.closedtrades`/`wintrades`/`losstrades`/
`eventrades`/`opentrades`, `strategy.closedtrades.first_index`), and the derived
metrics (`strategy.avg_trade`/`avg_winning_trade`/`avg_losing_trade`,
`strategy.max_drawdown`/`max_runup`/`max_contracts_held_all`). Percent forms are
available for the average, profit/loss, open-profit, drawdown, and runup metrics
(`strategy.*_percent`). Each is a `BuiltinSeries` variant
(`BuiltinSeries::is_strategy()`) lowered to the ordinary `READ_BUILTIN` opcode —
no new opcode — and reads off a **per-bar broker snapshot** frozen at the start
of the bar (after the prior bar's fills), so history
(`strategy.position_size[1]`) reads the prior bar's snapshot. Counts and
`closedtrades.first_index` push **int**, numeric account/position metrics push
**float**, and `position_entry_name` pushes **string**. Empty or inapplicable
numeric/string metrics surface as `na`. A position size, profit, percentage,
commission or excursion of zero never has a minus sign, here, in the
`strategy` section and in the per-trade accessors (**verified**:
`strategy_values_of_zero_have_no_minus_sign`). The getters are compile-gated to
`strategy()` scripts (`E0241`). The strategy getter surface is covered by
`complete_strategy_surface_compiles_to_validated_csil`; the established
position/PnL getters are also value-asserted by
`strategy_position_size_and_avg_price_series`,
`strategy_openprofit_and_equity_series`, and the metric-getter tests in
`crates/pinewasm_vm/src/tests.rs`. The coverage matrix distinguishes the newer
getters that currently have compiler-level evidence only.

### Drawdown and run-up percentages

`strategy.max_drawdown_percent` is the largest fall of equity from its highest
value so far, as a percentage of that highest value. `strategy.max_runup_percent`
is the largest rise from the lowest value so far, as a percentage of that lowest
value. Both start at the initial capital. Open trades count at each bar's open,
high, low and close, in the order of the intrabar path (**verified**:
`global_excursion_percentages_keep_their_peak_trough_equity_definition`).

The percentages are not `strategy.max_drawdown` and `strategy.max_runup` divided
by equity. Those amounts start at the highest or lowest equity of the closed
trades, so an open profit or loss does not move the start (**verified**:
`trade_anchored_global_excursions_include_prior_closed_equity_gaps`).

The drawdown amount counts all open trades together (**verified**:
`pyramided_trades_under_water_add_up_in_the_account_drawdown` in
`crates/pinewasm_broker/src/broker.rs`). The run-up amount counts each trade on
its own and keeps the largest result (**assumed** for several open trades). It
is equity just before the entry fills, at the fill price, minus the lowest
equity of the trades closed before that fill, plus the trade's own best open
profit before its entry fee. Later profit of other open trades does not count.
After a partial exit, only the quantity that is still open counts. For example,
with a capital of 1000, a strategy buys one unit at 100 and five more at 120. At
130, equity is 1080, but the run-up is 70: 20 from the first trade before the
second entry, and 50 from the second trade.

The percentages and the amounts also differ with one trade. For example, a
strategy with a capital of 1000 buys one unit at 100. The price then rises to
150 and falls to 50, so equity goes from 1050 to 950. The percentage is
100 / 1050, or 9.52. The amount is 50, from 1000 to 950.

The Pine reference gives a formula that divides by the entry price times the
quantity. PineWASM uses that basis only for the per-trade percentages below. In
the run result, `strategy.maxDrawdownPercent` has a basis of its own: the fall
from the highest equity of the closed trades, with the fees of open trades, as a
percentage of that equity (**verified**:
`drawdown_percentage_has_its_own_trade_anchored_maximum`). It is 5 in the
example.

### Per-trade accessors, risk rules, and account conversions

The broker **retains its closed-trade list** and its **open lots**, exposed to
the script through indexed accessor functions:

- `strategy.closedtrades.<field>(trade_num)` reads one closed trade;
  `strategy.opentrades.<field>(trade_num)` reads one open lot. `trade_num` is a
  `series int` index, **0 = the oldest** trade. An out-of-range (or negative, or
  `na`) index reads `na` — never a Rust panic. Fields: `entry_price`,
  `exit_price` (closed only), `size` (signed: + long, − short), `profit`,
  `commission` (the trade's pro-rated entry share plus its exit commission),
  `entry_bar_index`/`exit_bar_index`, `entry_time`/`exit_time` (the bar's epoch
  ms, mapped through the feed's time axis), `entry_id`/`exit_id`,
  `entry_comment`/`exit_comment`. Open-trade `profit` is marked to the current
  close, or to the [actual close](#actual-prices-for-orders) when orders fill at
  actual prices; `max_runup`/`max_drawdown` track the best/worst per-lot
  excursion using the high/low of the same bars and are preserved onto closed
  trades. The corresponding
  `profit_percent`, `max_runup_percent`, and `max_drawdown_percent` accessors
  divide those account-currency amounts by entry notional and multiply by 100.
  Accessors are `CALL_PURE` tags (no new opcode) and, like the getters, are
  compile-gated to `strategy()` scripts (`E0241`). The non-percent fields are
  value-asserted by
  `strategy_closedtrades_accessors_read_each_closed_trade`,
  `strategy_closedtrades_commission_includes_entry_and_exit`,
  `strategy_closedtrades_track_max_runup_and_drawdown`,
  `strategy_opentrades_accessors_read_the_open_position`,
  `strategy_opentrades_track_profit_runup_and_drawdown`. Closed-trade percent
  values are also value-asserted; the open-trade percent call surface currently
  has compiler-level evidence only, as listed in the coverage matrix.
- `strategy.default_entry_qty(fill_price)` estimates the quantity that a new
  entry would use at `fill_price` when no explicit `qty` is supplied. It honors
  the strategy declaration's quantity mode/value, account-currency conversion,
  symbol `pointvalue`, and `mincontract` quantization; it does not place an
  order. **Verified:**
  `strategy_fx_rate_is_bar_aligned_across_sizing_pnl_commission_and_wire`.
- `strategy.risk.max_position_size(contracts)` is a compile-time-registered
  directive (an `ORDER` primitive, tag 7) evaluated each bar; it caps the
  broker's opened **same-direction** exposure, dropping the excess of an
  oversized entry. The last value registered on a bar holds.
  **Verified:** `strategy_risk_max_position_size_caps_an_oversized_entry`.
- The arguments of every `strategy.risk.*` call are evaluated at the start of
  each execution, ahead of the script. They have the value that the script's
  own variables hold where the call stands, so a later assignment does not
  change them. A call in a loop that reads a variable which the same loop
  changes has no such single value and is refused (`E0251`). **Verified:**
  `a_risk_limit_ignores_what_a_later_line_changes`,
  `a_risk_limit_that_differs_between_passes_of_a_loop_is_refused`.
- `strategy.risk.allow_entry_in(value)` (tag 8) restricts the **entry
  direction**: `strategy.direction.long` blocks short entries,
  `strategy.direction.short` blocks long entries, `strategy.direction.all` (the
  default) allows both. A `strategy.entry` opening a blocked direction is
  dropped, while an entry in the blocked direction may still close an opposite
  open position instead of reversing into the disallowed direction; the last
  value on a bar holds.
  This is **enforced. Verified:**
  `strategy_risk_allow_entry_in_restricts_entry_direction`.
- `strategy.risk.max_drawdown(value, type)` (tag 9) is compile-registered and
  const-folded. The `type` argument is required and accepts
  `strategy.percent_of_equity` or `strategy.cash`; omitting it is `E0204`.
  The rule is **enforced** against the broker's peak marked equity. On breach,
  pending orders are cancelled, open lots are force-closed at the current
  close, and future entries are permanently halted. **Verified:**
  `strategy_risk_max_drawdown_cash_halts_and_flattens`,
  `strategy_risk_max_drawdown_percent_halts_and_flattens`,
  `strategy_risk_max_drawdown_requires_type_and_accepts_percent_and_cash_units`.
- `strategy.risk.max_intraday_loss(value, type)` (tag 10) is **enforced** against
  session-start marked equity. A breach cancels pending orders, force-closes open
  lots, and blocks new entries until the next session. **Verified:**
  `strategy_risk_max_intraday_loss_cash_halts_and_flattens_for_session`.
- `strategy.risk.max_intraday_filled_orders(count)` (tag 11) is **enforced** per
  session. Once the filled-order limit is reached, pending orders are cancelled
  and new entries are blocked until the next session. **Verified:**
  `strategy_risk_max_intraday_filled_orders_halts_until_next_session`.
- `strategy.risk.max_cons_loss_days(count, alert_message?)` (tag 12) is
  **enforced** at session boundaries. Once consecutive losing sessions reach the
  limit, future entries are halted for the rest of the run. **Verified:**
  `strategy_risk_max_cons_loss_days_permanently_halts_after_limit`.
- `//@strategy_alert_message <text>` sets the strategy's default message
  in `StrategyInfo.alert_message`. It must appear on its own line. A tab
  or `=` can also separate the message from the name. The last annotation
  wins. The field is empty if none is present. The interpreter stores the
  text, including any placeholders, for the host to display.
- `strategy.convert_to_account(value)` / `strategy.convert_to_symbol(value)` are
  currency-conversion interfaces. They are the **identity** unless a host rate
  table supplies a `currency_rate/<from>/<to>` entry (the same host-data pattern
  as `request.currency_rate`), where `<from>`/`<to>` are the symbol currency
  (`syminfo.currency`) and the account currency (`strategy(currency=)`). A
  currency token of `"NONE"` (the default) or equal from/to currencies is
  identity. **Verified:**
  `strategy_convert_to_account_is_identity_without_a_host_rate`.

## Resource limits and runtime errors

`RunOptions` (all enforced per run):

| Option                     | Default               | Enforcement                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       |
| -------------------------- | --------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `max_instructions_per_bar` | 64,000,000            | one unit charged per executed instruction, with honest extra charges for work inside an instruction. `WINDOW_MEAN` and rescanning `CALL_TA` functions charge their window work; O(n) collection calls charge their element work; numeric `CALL_PURE` functions cost one unit, while string-bearing pure calls precharge the UTF-8 bytes inspected plus a conservative projected output size. `STR_CONCAT` likewise charges its projected result bytes. A strategy's order call charges one extra unit for every four parts of the order book that it goes through: waiting orders, stored exits, open trades and filled entry orders with a quantity left to exit. While exits with and without `from_entry` are both stored, or a call gives one kind the id of the other, each part costs a whole unit. So a loop of order calls over a large book can reach the limit, also when the calls change nothing. A `strategy.exit()` call charges four more for each open trade after the first that it can close. Exhaustion aborts with `InstructionLimitExceeded` before a projected string allocation — **verified**: `instruction_limit_is_enforced`, `window_mean_metering_charges_length_units`, `call_ta_metering_charges_the_window_cost`, `call_pure_costs_one_budget_unit`, `str_repeat_large_projection_exhausts_tiny_instruction_budget_before_allocating`, `an_order_call_charges_the_book_it_goes_through`, `a_loop_of_order_calls_that_change_nothing_reaches_the_instruction_limit`, `an_exit_charges_the_trades_it_can_close` |
| `max_instructions_per_run` | 4,000,000,000         | independent cumulative counter shared by all historical bars and realtime ticks, and by every start of a run that [grows its history buffer](#max_bars_back-how-far-history-reaches). Every dispatch and honest extra charge decrements both counters before effects, except that each lower bar of the [bar magnifier](#bar-magnifier) costs four instructions of this counter only; exhaustion aborts with `RunInstructionLimitExceeded` — **verified**: `cumulative_instruction_budget_is_exact_across_bars` and the native and VM-backed AOT budget tests in `crates/pinewasm_aot/tests/differential.rs`. On a live tick, a `request.security` expression that the [tree](#compound-sub-expressions) holds costs only the chart bars since its last read, and every chart bar the first time. One that [runs as a program](#requested-expressions-that-run-as-programs) also costs one unit for every chart bar of the run, so a long live session on a long history can reach this limit: on 20,000 bars, three such requests cost about 60,000 units a tick |
| `max_string_bytes_per_run` | 268,435,456 (256 MiB) | cumulative bytes reserved for runtime-created scalar strings from constant pushes, `CALL_PURE`/`STR_CONCAT`, collection clones/splits/joins, broker-retained order metadata, and textual regex compilation/cache storage. Projectable outputs reserve before allocation; reservations are conservative and are never returned, so allocation churn is bounded as well as retained output. One case is different: a run or a request program that starts again to [grow its history buffer](#max_bars_back-how-far-history-reaches) does not count the strings of its earlier start (**verified** by `a_run_that_starts_again_does_not_count_its_earlier_text` and `a_request_that_starts_again_keeps_the_limits_of_its_bar`). Exceeding the cap aborts with `StringLimitExceeded`. `str.match` additionally limits patterns to 16 KiB before and after their translation for the regex engine, its memo to 64 entries and 256 KiB of textual keys/errors, regex backtracking to 100,000 steps, and delegated NFA/DFA construction to 256 KiB each; the error names the limit — **verified**: `string_allocation_budget_is_cumulative_across_bars`, `pushing_owned_string_constants_is_charged_before_each_clone`, `array_new_string_charges_every_clone_without_double_charging_elements`, `str_split_rejects_100001_pieces_before_collecting_or_reserving_strings`, `broker_growth_and_retained_strings_are_reserved_before_order_effects`                                                                                                                                                                                                                                                                                                                                                                                                                                                                                              |
| `max_vm_bytes_per_run`     | 268,435,456 (256 MiB) | overflow-safe logical-payload preflight covers slot rings and the SMA, WMA, extremum and pivot observation rings, each capped at the run length rounded up to a power of two (an incremental session charges their growth with the append that needs it), written flags, TA state, output/result copies, stack/profile buffers, nested feed/run-option/program clones, the resolved input table with its string copies, strategy bar state, realtime traces, synthesized identity lanes, and incremental feed/output growth before large nested allocation. Script-selected security/pivot/time memo caches charge their projected storage and O(bars) construction before compute (a security memo that replaces one dropped by a live tick charges only the growth; the engines of [request programs](#requested-expressions-that-run-as-programs) kept between live ticks count while they are kept), and each resolved request selector charges its bytes. Sparse table cells and log/alert growth reserve conservative cumulative bytes before effects, so clear churn cannot recycle the cap. An order call reserves, before its effects, only what the [order state](#memory-of-orders) can grow beyond its largest size so far, so replacing or cancelling orders does not add up, and a cancelled order gives nothing back. The counter is not a process-RSS or allocator-capacity ceiling. Realtime rollback snapshot allocations—including duplicated slot/output cells, retained TA-engine payload, the heap arena (including collected slots), drawing/table state, alert-dedup state, the bar start kept for a re-run of the last committed bar and its broker checkpoint—are outside this byte counter. Other collection/string/object and drawing limits constrain portions of the source state, but snapshot duplication can make peak process memory exceed `max_vm_bytes_per_run`. Exhaustion aborts with `VmMemoryLimitExceeded` — **verified**: `vm_preallocation_budget_accepts_exact_limit_and_rejects_one_byte_over`, `nested_market_data_and_run_options_are_rejected_before_vm_cloning`, `vm_preallocation_budget_counts_the_run_input_table_at_exact_limit`, `realtime_trace_is_included_in_the_preallocation_budget`, `realtime_preallocation_reserves_synthesized_identity_lanes`, `incremental_advance_uses_the_one_shot_realtime_memory_budget`, `broker_growth_and_retained_strings_are_reserved_before_order_effects`, `tampered_slot_ring_is_rejected_before_nested_allocation`, `preflight_charges_each_slot_its_own_ring`, `preflight_still_refuses_many_deep_slot_rings`, `an_append_whose_buffers_do_not_fit_changes_nothing`, `a_selected_length_decides_what_its_window_reserves`, `script_selected_resample_caches_respect_the_vm_memory_budget`, `table_merge_cells_respects_cumulative_vm_memory_budget`, `event_stream_respects_cumulative_vm_memory_budget`, the tests in `crates/pinewasm_vm/src/tests/order_memory.rs`, and the public-API order test `waiting_orders_are_bounded_and_replaced_orders_are_not` in `crates/pinewasm_aot/tests/order_reservation_bound.rs`. A `request.security` expression that a live tick has read keeps its state for the next ones. Its memory stays reserved on ticks that do not read it |
| `max_stack_depth`          | 4,096                 | checked on every push; exceeding it aborts with `StackOverflow` — assumed (no dedicated test; guard is unconditional in `Vm::push`)                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                               |
| `max_bars`                 | none                  | caps a history-only bar loop at `min(max_bars, data bars)`. `request.security` groups only those bars. A nonempty realtime segment requires the complete supplied history and rejects a truncating value before execution — **verified**: `max_bars_limits_execution`, `realtime_rejects_a_truncated_historical_feed`                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                  |
| `random_seed` | none | the seed of the `math.random` calls that pass no `seed` argument. Without it they use a fixed built-in seed. It has no limit and no cost. See [`math.random` determinism](#mathrandom-determinism). **Verified**: `random_seed_selects_the_stream_of_unseeded_calls`, `a_run_seed_needs_no_budget` |
| `time_now` | none | what `timenow` reads on every bar, in epoch milliseconds. Without it `timenow` is the close of the last bar. It has no limit and no cost. See [the clock that `timenow` reads](#the-clock-that-timenow-reads). **Verified**: `run_clock_sets_timenow_on_every_bar`, `a_run_without_a_tick_clock_keeps_no_clocks` |
| `max_collection_elements` | 4,000,000 | A budget of live elements across all collections and objects (array items, matrix cells, map pairs, object and drawing fields). On a 64-bit host an element takes 32 bytes and a map pair 64, so the default allows about 128 MB of them, or twice that in maps, plus the room that collections keep spare as they grow and shrink. Strings have a budget of their own, and the copies that a realtime session keeps of the heap are not counted. Separately, one array or matrix holds at most 100,000 elements and one map 50,000 pairs; no option changes that. Constructors and growth preflight both; explicit shrink returns budget. A [request program](#requested-expressions-that-run-as-programs) may hold what the script leaves of the budget. The arrays of `request.security_lower_tf` count like every other array. The VM collects unreachable objects at bar boundaries (see [collections](#collections-the-reference-value-heap) for when), marking only the slot cells that can still be read, the current persistent values, operand roots, and live drawings. A single bar can still exceed the cap before the next collection and abort with structured `CollectionLimitExceeded`. **Verified**: `heap_limit_bomb_is_structured_error_no_hang`, `unrelated_dynamic_window_does_not_pin_bar_local_arrays`, `collection_history_reader_survives_unrelated_dynamic_window_gc`, `persistent_collections_survive_collection`, the tests in `crates/pinewasm_vm/src/tests/collection_sizes.rs`, `both_engines_collect_at_the_same_element_counts` and heap reserve/collect tests. |

### String length and the allocation budget

A script string can contain at most 40,960 characters. The interpreter
counts Unicode scalar values, as `str.length` does. The Pine manual does not
name the unit, so this is **assumed**. A 40,960-character
string is legal even when each character occupies several UTF-8 bytes.
Creating a longer value stops execution with `StringLimitExceeded`.
The rule includes string inputs, formatted log messages and text used to
select a request. Reading metadata that the host supplies, such as
`syminfo.description`, is not limited, also through a variable. Each string
made from it is, and so is an element read from a collection that holds it. A
combined host key may be longer than any individual argument.

An overlong literal in a skipped branch causes no error until the branch
runs. The compiler retains the literal push even for an unread assignment.
Native modules that cannot enforce that check leave execution to the
interpreter. Increasing the cumulative string budget cannot make a single
oversized value legal.

### Sizing a run for a long chart

The string budget counts bytes allocated throughout the run. For example,
appending ten fragments to one message can allocate ten progressively longer
strings, plus temporary strings inside each fragment. Keeping just the final
message in a variable does not refund those bytes.

For a host running a known script, measure a representative prefix with the
same inputs. If a 256 MiB budget runs out after about 16,400 bars and the
text workload stays steady, 56,000 bars will need roughly 875 MiB
(`256 × 56000 / 16400`). A 1 GiB cumulative allowance gives that workload
some headroom. Set `maxStringBytesPerRun: 1073741824` in the JavaScript
run options or `max_string_bytes_per_run: 1 << 30` in Rust. Recheck with
longer strings, different inputs and live ticks. A message that grows with
the chart can cost more per bar as the run progresses.

Use the same approach separately for a cumulative instruction error
(`maxInstructionsPerRun` in JavaScript, `max_instructions_per_run` in Rust).
Keep the per-bar instruction limit and the live memory limit independent.
For untrusted scripts, cap any increase at the host's own resource limits.
A shorter history changes the context available to indicators and strategies.

#### Memory of orders

A strategy's orders count against `max_vm_bytes_per_run` by what the broker
holds, not by the number of calls. A call that modifies an unfilled order does
not add up over the run. The run keeps the room of the largest state it has
reached: a cancelled order leaves its room for the next one, and the counter
never goes down.

| Part | Bytes |
| --- | --- |
| A waiting order, or an exit order on an open trade | 2,560 |
| An exit order that a waiting entry can still create when it fills | 2,560 |
| A `strategy.exit()` call in force, or a `strategy.risk.*` call | 1,536 |
| An open trade | 2,048 |
| A filled entry order with a quantity left to exit | 256 |
| An exit that has filled for such an entry order | 96 |
| A closed trade that is still in the report's trade list | 1,536 |
| Every closed trade of the run | 128 |
| An order-fill alert | 256 |
| An active trail that a call changes, until the script runs again | 96 |
| A reached stop-limit order that a call changes, until the script runs again | 32 |

Texts come on top: ids, comments, alert messages and OCA names count for each
part that holds a copy. Each order and open trade also counts the longest id
and comments that one closed trade can copy, and each waiting entry and open
trade the longest `strategy.risk.*` alert message. An exit for all of a trade
leaves nothing for the exits after it, so they add no exit order to a
waiting entry. Every partial exit with an id of its own counts for each waiting
entry it can apply to, also when earlier ones already use up the entry. Calls
that name two entries are two exits, also with one id. A call that
repeats an entry still keeps room for one more order.

For example:

- Three `strategy.exit()` calls on every bar for one position reserve about
  12 KiB, on 1,000 bars and on 56,000.
- 10,000 orders that wait at the same time reserve about 25 MiB.
- 50,000 closed trades reserve about 6 MiB, plus at most about 13 MiB for the
  trade list when each fill closes one trade. The list covers the last 9,000
  filled orders.

If a strategy really holds more, raise `maxVmBytesPerRun` in JavaScript or
`max_vm_bytes_per_run` in Rust. Texts of order calls also count against the
string budget, and there every call adds up: a long alert message on every
bar can need a larger `maxStringBytesPerRun` instead.

Fills reserve nothing themselves, because an order or an open trade already
counts at least what it turns into. The exception is a margin call. It places
an order of its own, and the next order call counts its trade. **Verified**:
`order_memory_never_grows_without_an_order_call` and the other tests in
`crates/pinewasm_broker/src/broker/order_memory_tests.rs`.

**Loop metering.** Loops (`for`, `while`) introduce no special charge:
every instruction the loop executes — the header comparison, the body, and
the counter advance — is metered at its ordinary per-instruction cost, and
the loop's back-edge `JUMP` counts like any other. A loop that iterates `k`
times therefore charges roughly `k ×` its per-iteration instruction count
against both the per-bar budget (`max_instructions_per_bar`) and the run-wide
budget (`max_instructions_per_run`). The per-bar counter is the immediate
safety mechanism against non-terminating loops: a `while true` or simply a
very long loop aborts with a structured `InstructionLimitExceeded` once the
bar's budget is exhausted — never a hang. A `for` with a nonpositive explicit
step instead aborts immediately with a structured runtime error; zero
literal steps compile. **Verified**:
`infinite_while_true_hits_the_instruction_budget`
(`crates/pinewasm_vm/src/tests.rs`).

**Unused code.** The compiler removes calculations and `for` loops that no
output depends on ([rules](language-support.md#unused-code)). Removed code does
not run. It costs no instructions, it has no rows in the profile, and it is not
in the program's `budget_reference`. An unused literal, as in
`x = 1`, is removed in a later step and is in that reference.

- Unused work that can fail still runs, and its error still stops the script
  (*assumed*).
- An unused `while` loop still runs, so `while true` still reaches the
  instruction limit. The same holds for a `for` loop that may never end, such
  as one with a float counter (*assumed*).

**Verified**: the tests in `crates/pinewasm_compiler/tests/unused_code.rs`.

Expected validation, resource-limit, and execution failures use a structured
`RuntimeError`:

```text
RuntimeError { kind, message, bar_index?, instruction_offset?, span? }
```

For an ordinary runtime error, `span` comes from the optimized instruction's
source-map entry. A compiler-produced program that deletes CSIL instructions
also retains a versioned, bounded pre-deletion reference (code, exact spans,
and stack bound). Validation checks that this reference is executable and that
the deterministic optimization passes named by its version reproduce the
supplied target. Version 1 names the three-stage pipeline (dead literal stores,
single-use transfers, entry-prefix aliases) and
artifacts that carry it keep validating. Version 2 names the current
five-stage pipeline, which adds flow-sensitive aliases and jump threading.
The compiler emits the lowest version whose pipeline reproduces the program, so
a program the two new stages leave unchanged serializes exactly as before.
Validation rejects any other version. On a
fresh one-shot or prepared run that stops at a per-bar or run-wide
instruction limit, the VM replays that reference with the same market data,
inputs, and run options. It uses the reference error's source span only when
the error kind, bar, and committed plots, visuals, drawings, logs, alerts, and
strategy prefix match. The reported `instruction_offset` remains the actual
optimized CSIL offset. If replay does not match or cannot run, the span stays
at the optimized opcode's direct source origin. Realtime runs, persistent
incremental sessions, and AOT execution use that direct-origin fallback.
Retaining the reference increases serialized artifact size and VM memory
admission cost. Reference validation and deterministic reoptimization run on
every public `run_program` call; `PreparedProgram` validates once at admission.
Reference execution runs only after a candidate budget failure. The 16 MiB
reference admission cap counts reserved instruction/span vectors, nested
opcode strings and cell attributes, boxed secondary-expression nodes, and
JSON-encoded content. It is an accounting bound, not a process memory limit.
Reading a program from JSON leaves no spare room in these vectors, so the cap
admits every reference that the compiler retained
(`the_unoptimized_copy_takes_the_same_room_after_a_round_trip`). Instructions are
larger on a 64-bit host than in WebAssembly, so a 64-bit host can still refuse a
reference that was retained in WebAssembly.
Strict CSIL decoders
must admit the optional `budget_reference` field before they can ingest newly
optimized artifacts. Programs with no deletion keep the same JSON shape.
A 1705-byte regression fixture is pinned by SHA-256. Current ordinary plots
include explicit default paint, so the corresponding Rust artifact is now
2445 bytes and includes `PushColor` and `PlotStyledF64`. Separate Rust tests
pin these current bytes, compare reference and optimized VM outputs, exercise
the instruction-budget boundary, and reject a forged reference. These finite
checks cover the styled artifact, which has no formal proof.

The reference's span authenticity depends on trusting the compiler-produced
source map: validation can check the rewrite and surviving spans, but cannot
recover erased source text from a serialized artifact alone.

Some `RuntimeErrorKind`s (the [Rust API guide](rust-api.md) lists all of them):

| Kind                          | Raised when                                                                                                                                                                                                                                                                                                                                            |
| ----------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `MalformedMarketData`         | OHLCV arrays have unequal lengths, `mintick` is non-finite or not positive, or `standardOhlc` breaks the rules for [actual prices](#actual-prices-for-orders) (checked before bar 0; `bar_index`/`span` are absent) — **verified**: `malformed_market_data_is_a_structured_error`, `invalid_mintick_is_a_structured_error`, `malformed_actual_prices_are_refused_for_every_script`. Also a [realtime tick](#realtime-tick-execution) whose time or actual prices do not go with the history (`bar_index` is the tick's bar) — **verified**: `overflowing_market_timestamps_are_structured_failures`, `a_run_on_actual_prices_needs_them_on_every_tick` |
| `InstructionLimitExceeded`    | a bar exceeds `max_instructions_per_bar`                                                                                                                                                                                                                                                                                                               |
| `RunInstructionLimitExceeded` | the complete run exceeds `max_instructions_per_run`                                                                                                                                                                                                                                                                                                    |
| `VmMemoryLimitExceeded`       | predictable or dynamic VM-owned state exceeds `max_vm_bytes_per_run`, or its checked size arithmetic overflows                                                                                                                                                                                                                                         |
| `StackOverflow`               | the operand stack would exceed `max_stack_depth`                                                                                                                                                                                                                                                                                                       |
| `StackUnderflow`              | a pop on an empty stack — unreachable after validation; kept as defense in depth                                                                                                                                                                                                                                                                       |
| `TypeMismatch`                | an operand has the wrong runtime type (float arithmetic on non-float, int arithmetic on non-int, comparison on non-numeric, logic on non-bool, plot of non-float, equality across types) — unreachable for validated programs except where the validator's abstract type is `Any`; **verified** on a corrupted program by `runtime_errors_carry_spans` |
| `InvalidProgram`              | structural failures the validator would have caught (constant/slot out of range, running past the end) — defense in depth for callers that skip `validate`                                                                                                                                                                                             |

The VM assumes callers run `pinewasm_csil::validate` first and re-checks the
cheap invariants at execution time. A panic is a defect rather than a supported
failure mode; the defensive error kinds above cover the malformed states that
the runtime explicitly checks.

## Determinism

Given the same `(program, market_data, options)`, `run` produces
identical output, byte for byte. The VM consults no clock, no OS random
source, and no environment; float arithmetic is IEEE-754 `f64` with
non-finite results normalized to `na`, int arithmetic is checked i64
with overflow normalized to `na`; iteration order is fixed by the
bytecode, ta-engine state evolves purely from the executed instruction
sequence and the input data, and `math.random` draws come from the VM's
own deterministic per-run PRNG (see above). **Verified by tests**
`deterministic_across_runs` (including `math.random` cases) and
`ta_engine_is_deterministic_across_runs` (recursive, windowed, and
condition-driven engine state), and
bounded generated malformed inputs are property-tested by
`compile_and_run_never_panics` in
`crates/pinewasm_compiler/tests/pipeline.rs`. That test is regression evidence,
not an exhaustive proof of totality over arbitrary inputs.

## Realtime tick execution

Execution over the supplied history runs each bar once and commits it. On top of that,
`RunOptions.realtime: Option<RealtimeSim>` appends an optional **realtime
segment** that replays bar-by-bar rollback semantics. It runs after the
historical loop (and is skipped if history aborted).

**Model.** `RealtimeSim { ticks: Vec<Tick> }`, where each
`Tick { bar_index, open/high/low/close/volume, time, trading_day, time_now,
is_bar_close }` is one price update. `trading_day` and `time_now` are optional.
`time_now` is the
[clock that `timenow` reads](#the-clock-that-timenow-reads). Once a tick has one, a
session reserves 16 bytes for each live bar. A tick's `bar_index` must be either
the last committed bar (re-run it) or the append index `bars` (open a fresh
realtime bar); any other index is a structured `InvalidProgram` error (not a panic). While a bar is
open, the only valid index is that bar: a tick that would re-run or append
another bar before the open bar's `is_bar_close` tick is the same error, so an
open bar is never abandoned uncommitted.

A tick can also carry `standard_ohlc`, the [actual prices](#actual-prices-for-orders)
of its bar so far. When orders fill at actual prices, a tick without them stops
the run. A tick that has them stops the run when the history has none. Both are
`MalformedMarketData`, before the tick changes anything (**assumed**). Runs that
do not use actual prices ignore the field
(`a_run_on_actual_prices_needs_them_on_every_tick`). For each tick the driver:

1. **Opens or re-runs the bar.** The first tick on a bar opens it: it appends
   a bar if `bar_index == bars`, carries persistent (`var`/`varip`) slots
   forward from the prior bar exactly like a historical bar, and takes a
   `StateSnapshot` of the bar's start. An append records the tick's `time`; if
   history used the synthetic axis, the VM first materializes those historical
   opens so the host timestamp remains observable. A realtime run must use the
   complete supplied history (`max_bars` may not truncate it). A first tick
   that re-runs the last committed bar instead restores that bar's start: the
   VM keeps the snapshot taken before history ran its last bar (only when a
   realtime segment follows), or the open-bar snapshot of a realtime bar that
   committed, and rolls back to it with the same rule as a later tick. The
   committed run of the bar has already spent its `math.random` draws, fed TA
   engines, created drawings and fired alerts, so a re-run from the committed
   state would apply the bar twice. For a strategy the VM keeps the broker's
   start of the bar with it, taken before the bar's risk session begins, and
   restores it on this first tick only: the committed run has already filled
   and placed the bar's orders and sampled its equity, while the ticks of an
   open bar deliberately keep the broker's state (see the strategy notes
   above). Prior-bar cells that the bar's
   `table.delete` rewrote to `na` (such as `t[1]`) are outside the snapshot,
   so the VM journals them on that bar too and restores them with its start.
   `varip` cells keep their committed values, so they count the history
   execution and every re-run tick. Every later tick on the same bar first
   **rolls back** to that snapshot. **Verified** by the
   re-run tests in
   `crates/pinewasm_vm/src/tests/vm_session_group/random_rollback.rs`.
2. **Overwrites OHLCV** for the bar with the tick's snapshot.
3. **Executes `main` once** with the barstate flags set for this tick.
4. **Commits on `is_bar_close`.** The current cells become permanent history;
   an appended bar now counts toward `bars_executed`, and the next tick opens
   a new bar. Non-close ticks leave the bar open for the next rollback.

This rollback rule: within a realtime bar every execution starts from the
same committed state, so a plot's committed value is always the value from the
bar's **closing** tick, and only that value lands in `RunOutcome.plots`. When
`RunOptions.realtime_trace` is set, `RunOutcome.realtime_trace:
Option<Vec<PlotTickSample>>` additionally records each tick's post-execution
plot values (the intrabar wiggle) — the committed history still holds only
bar-close values.

**`StateSnapshot` and cost.** The snapshot is an explicit struct holding the
current-bar cell of every **non-`varip`** user slot, the per-slot `written`
flags, every plot/color current-bar cell, every TA engine state, the bar-start
collection heap, live drawing registry, alert-dedup set, and the `math.random`
draw counter. Rollback restores these while retaining the graph selected by
`varip` slots and marked user-defined fields. An update to an open bar also keeps the alerts that have fired
and the alert-dedup set; only a re-run of a committed bar restores them. When
the script calculates again on the closing tick, the close-only alerts of the
calculation before it are removed (**Fired alerts**, below). The start a re-run restores is the same snapshot, kept after
the bar commits, plus for a strategy a broker checkpoint. The checkpoint
clones the live state of the bar's start: the pending orders, exit recipes
and open lots, the risk rules, and the fixed-size metrics, risk counters and
margin state. Its size grows only with that live state (the order book and
the open position), not with the length of the run. The parts that grow
with the run are kept as marks: each per-bar lane's length and its entries
from that bar on (strategy snapshots, equity, margin, currency rates), the
number of report P&L samples, the number of order-fill alerts, and the
closed-trade count. Until the next checkpoint the broker also journals each
of the rows closed before it that leaves the retention window, so a restore
can put it back. Only the latest checkpoint restores, and draining the
order-fill alerts makes it stale; the VM drains them only from a copy of the
broker when it builds a result, and at the end of a run. A strategy takes one
at every realtime bar open and at the last history bar of a run with a realtime
segment. Restoring a start does not return what the replaced run reserved
against `max_vm_bytes_per_run` or `max_string_bytes_per_run`. A re-run charges
its strings again, as appending the bar with the same ticks would. Its orders
use the room that the replaced run's orders had, so they reserve only what
goes beyond the largest order state so far (**verified**:
`a_rerun_charges_strings_again_and_order_memory_only_above_its_peak`). Snapshot
allocations include duplicated slot/output cells, retained TA-engine payload,
the heap arena (including collected slots), drawing/table state, alert-dedup
state and the broker checkpoint. They are outside the deterministic `max_vm_bytes_per_run` byte
counter, including the start kept for a re-run: a session reserves what the
same history without a realtime segment reserves, a re-run reserves nothing
for its start, and an append reserves only its feed and output growth
(**verified**: `the_kept_rerun_start_is_outside_the_vm_byte_counter`). Other
collection/string/object and drawing limits constrain portions of the source
state, but snapshot duplication can make peak process memory exceed that
setting. There is no structural sharing.

**Log observations.** Recorded `log.*()` events remain in creation order,
including messages from non-closing realtime ticks. Rollback does not remove
those observations when it restores script state. One-shot realtime runs and
persistent incremental sessions use the same retention policy.
String-allocation and event-entry memory limits still constrain cumulative
log growth; a failed append leaves previously recorded events intact.
The regressions in `crates/pinewasm_vm/src/realtime_log_retention_tests.rs`
check complete event contents and ordering, state/drawing rollback, and
resource stops. The current log retention policy is covered by these tests
and compares complete outcomes.

**Fired alerts.** The VM keeps fired script alerts across updates to an open
realtime bar, in execution order. On these updates, `alert.freq_all` records every call, including
identical messages. Each `alert.freq_once_per_bar` call site keeps its first
message. `alert.freq_once_per_bar_close` and true `alertcondition()` sites
fire once per site on the update that closes the bar. A strategy can calculate
more than once on that update, after order fills. Only its last calculation
reports close-only alerts, as on a historical bar: each new calculation first
removes those of the one before it. If a call does not occur in the last
calculation, its alert is not reported. The other alerts of all calculations
stay. A new bar resets the sites. Explicitly replacing a
committed bar first removes that bar's old alerts, then starts its replacement
from the same per-bar marker. Order-fill alerts still come from the broker,
after script alerts on the same bar. Event bytes and string bytes remain
charged across rollbacks, also for a close-only alert that a later calculation
removes. A failed reservation leaves earlier events intact.
See `crates/pinewasm_vm/src/realtime_alert_retention_tests.rs`.

**What rollback does not restore.** The run's cumulative meters are not part
of the snapshot: the runtime string bytes counted against
`max_string_bytes_per_run`, the VM byte reservations counted against
`max_vm_bytes_per_run`, and the instruction units counted against
`max_instructions_per_run` all stay charged for work a rolled-back tick did.
The room reserved for [orders](#memory-of-orders) stays too, and later ticks use
it. This is intentional: the meters bound allocation churn and total work over
the whole run, so repeating ticks on one realtime bar cannot reset them, and a
long realtime bar can exhaust a limit that the committed state alone would not
reach. **Verified by test**
`realtime_rollback_keeps_the_cumulative_run_meters`
(`crates/pinewasm_vm/src/tests.rs`).

**`varip`.** A `varip` slot is `persistent` (carry-forward + run-once init,
identical to `var`) but its current cell and `written` flag are
**excluded** from the slot snapshot/restore, so they survive rollback and
persist across ticks. For reference-valued cells, the runtime also retains the
reachable heap objects and rewrites moved handles as needed. The canonical
demonstration: over a 3-tick realtime bar a
`varip` counter counts ticks (3 increments) while a `var` counter counts bars
(1 net increment, because each tick rolls it back). `varip` is a slot
_attribute_ (`SlotDef::varip`), so no new opcodes were needed — reassignment,
history, and initialization all reuse the existing `var` machinery.

**`barstate.*`.** The seven predicates are `series bool` builtins wired to the
driver: `isfirst` (`bar_index == 0`), `islast` (the run's last bar — the
realtime bar when a segment exists, else the last historical bar), `ishistory`
/ `isrealtime` (committed bar vs. the open realtime bar), `isconfirmed` (the
closing execution of a bar — every historical bar, or a realtime bar's
`is_bar_close` tick), `isnew` (the first execution of a bar), and
`islastconfirmedhistory` (the last historical bar). In a history-only run,
both `islast` and `islastconfirmedhistory` are true on the final bar.
When realtime ticks follow, `islastconfirmedhistory` marks the historical
bar just before them and `islast` marks the realtime bar.

**Determinism.** The realtime path is as deterministic as the historical one:
the same tick script produces byte-identical `RunOutcome`s, and `math.random`
redraws identically after a rollback (each seed goes back to its position at
the start of the bar).

## Bounded user-slot history

The interpreter and AOT runtime store each user series slot in a bounded,
power-of-two ring rather than allocating one cell per chart bar. The program
ring is `(program.history_depth() + 1).next_power_of_two()`, where
`history_depth()` is the maximum of the effective `max_bars_back` (when a slot
is read at a runtime offset), literal user-slot offsets, and `WINDOW_MEAN`
lengths minus one. The interpreter gives each slot a ring sized from that
slot's own deepest read instead (at least one bar, never larger than the
program ring), as the AOT layout does; a slot read only at the current bar
keeps two cells however deep another slot reads. The per-slot depths come from
`pinewasm_csil::slot_history_depths_with_ta_inputs`, which classifies each
instruction exactly as `history_depth()` does. Slot `s` holds bar `b` at
`b & (ring[s] - 1)`, and because every slot ring is a power of two no larger
than the program ring, `(b & (program_ring - 1)) & (ring[s] - 1)` names the
same cell. The memory preflight charges each slot the ring it allocates, so one
run-time-length window no longer charges every slot the program ring.

A ring with one entry for each bar in the run covers every read, since nothing
before bar 0 is ever read. Each run-time window rounds its capacity up to a
power of two and caps it at the rounded run length. SMA, WMA, highest and
lowest keep observation rings up to 131,072 entries. A pivot can need up to
200,001 observations, so its ring can hold up to 262,144 entries. Each pivot
entry stores an eight-byte value and a native-width bar index. On a 64-bit
host the largest pivot ring costs 4 MiB, plus 4 MiB for the rollback copy.
The buffers for run-time median, mode and range follow the same sizing rule.
One run counts the bars its
realtime ticks can append. An incremental session doubles these buffers when an
append needs the room, and charges the growth with that append
(**verified**: `many_run_time_windows_fit_the_default_memory_limit`,
`a_session_doubles_its_buffers_as_bars_arrive` and
`an_append_whose_buffers_do_not_fit_changes_nothing` in
`crates/pinewasm_vm/src/tests/run_sized_buffers.rs`).

Slot-storage memory therefore stops growing with the chart once each ring covers
its slot's deepest read. Reads still
implement `bar - offset` and return `na` before bar
0; realtime snapshots capture and restore only the current ring cell for each
non-`varip` slot. Ring reuse and realtime rollback are verified by
`slot_history_is_a_ring_not_one_cell_per_bar` and the realtime tests in
`crates/pinewasm_vm/src/tests.rs`.

## `max_bars_back`: how far history reaches

A built-in series such as `close` or `volume` takes its values from the bars of
the run. It needs no buffer and no declaration. A series of the script (a
variable, a parameter or a calculation such as `(close - open)[n]`) keeps its
past values in a **history buffer**. The buffer grows when a historical bar reads past it, up
to the most history that a series can have. This follows the
[`max_bars_back` reference](https://www.tradingview.com/pine-script-reference/v6/#fun_max_bars_back).

**The most history.** `open`, `high`, `low`, `close` and `time` answer up to
10,000 bars back, the five that the
[Pine manual](https://www.tradingview.com/pine-script-docs/writing/limitations/#maximum-bars-back)
names (**verified** by `crates/pinewasm_compiler/tests/extended_history.rs`).
Everything else answers up to 5000. The longer history belongs to the built-in
itself: a variable or a parameter that holds `close`, and a calculation such as
`(close * 2)[5001]`, keep 5000. The manual's list is open-ended ("like open, high,
low, close, and time"), so it is **assumed** that any other built-in, such as
`volume`, `hl2` or `time_close`, keeps 5000. No declaration changes these limits.

**The buffer at the start.** One size holds for all series that the script reads
at an offset known only at run time. The semantic analyzer settles it as the
largest of:

- the `max_bars_back=N` argument of `indicator()` or `strategy()`, or `500`
  without one;
- every `max_bars_back(var, N)` call, at the top level, in a block, and in every
  function, method or library function that the script calls;
- every literal history offset in the script; one deeper than `5000`, which only
  the five series above allow, counts as `5000`;
- every other constant offset of a series of the script that is at most `5000`, such as
  `x[LEN]` with `LEN = 600`, or `x[2 * 300]` (**verified** by
  `a_constant_offset_counts_like_a_literal`).

`N` in a declaration must be in `0..=5000` (`E0219` otherwise). It is the least
history to keep, so `0` declares nothing and leaves the default. In a call, `N`
must be in `1..=5000`, and it is the least that `var` needs, so it can
raise the size but never lower it: in a script that declares no limit,
`max_bars_back(x, 10)` leaves every series at `500` (**verified** by
`a_small_max_bars_back_call_limits_no_series`).

Constant offsets are collected with their spans and counted in a **deferred
end-of-program pass**, as the declarations are (a `max_bars_back` call may
legally appear _after_ the offsets it covers). A constant offset therefore never needs a declaration: `x[501]`
in a script that declares nothing compiles, and raises the size to `501`,
exactly as `max_bars_back=501` would.

**On a historical bar the buffer grows.** When a read is past the buffer, the
run starts again from the first bar with a larger one: 1023, 2047, 4095 and then
5000 bars, the first of them that holds the read. The result is that of a run that had the
larger buffer from the start. Logs, alerts, drawings, orders, `var` and `varip`
values of the earlier start are gone
(**verified** by `a_series_of_the_script_grows_its_buffer`,
`a_buffer_grows_up_to_the_most_history_of_a_series` and
`a_run_that_starts_again_leaves_nothing_behind` in
`crates/pinewasm_compiler/tests/history_growth.rs`). The steps are **assumed**. A run
that never reads past its buffer does no extra work and needs no extra memory. Two things follow:

- All starts share `max_instructions_per_run`, so the limit bounds the whole
  work. A script close to that limit can stop with
  `RunInstructionLimitExceeded` although it would finish with a declared
  `max_bars_back`. This is **assumed**
  (`a_run_that_starts_again_shares_its_instruction_limit`). The other limits
  begin anew with each start.
- `x[bar_index]` over more than 4096 bars starts four times again and runs about 7700
  bars more. `max_bars_back=5000` in the declaration avoids that.

**On a live bar the buffer stays.** A live bar cannot start the run again. A
read past the buffer that the historical bars settled stops the run, or the
session, with `HistoryBufferLimitExceeded`. The message asks for a larger
`max_bars_back` (**verified** by `a_live_bar_keeps_the_buffer_that_history_settled`). A
script whose offsets grow with the bars needs that declaration for live use.
Built-in series are read on a live bar as on a historical one; that is
**assumed** (`live_bars_read_built_in_series_without_a_buffer`).

**Past the most history** there is nothing to grow. A _literal_ offset fails to
compile with **`E0233`**. Any other offset, also a constant name such as
`const int N = 5001`, stops the run with `HistoryBufferLimitExceeded` when the read executes, and
the message names the limit of the series. Negative and `na` offsets, and
offsets that reach before bar 0, read `na` (`false` for a bool).

**In a requested expression** the limits are the same, with one exception: a
constant offset other than a literal, such as `close[LEN]`, has no limit in an
expression that the [tree](#compound-sub-expressions) holds (**verified** by
`a_constant_name_in_a_requested_expression_has_no_limit`). A request that
[runs as a program](#requested-expressions-that-run-as-programs) has buffers of
its own. They begin with the size of the script and grow on historical and on
live bars, because the program runs over its own bars. An offset from an input
in an expression that the tree holds needs no buffer. A variable that only
copies one of the five series is read there as that built-in.

**Compiled modules** have buffers of a fixed size. A chart module hands a run
that needs a larger one back to the interpreter
([aot.md](aot.md#14-linked-chart-modules)). A standalone module stops with
"Indicator failure: history buffer limit exceeded (max_bars_back)"; a declaration avoids it.

The `max_bars_back(var, N)` call is **effect-only at the call site**: for a
variable it emits no opcode and has no per-bar execution cost. It raises the
size at the start, and with it the
user-slot ring capacity. It is a statement that can stand anywhere in the
script, and is `E0212` in expression position. In a function body it counts once
for every call of the function, so `N` can be a parameter that receives a
constant. A function that is never called asks for nothing. A call counts even
where its branch never runs.

`var` takes a value of every type that `[]` reads: numbers, `bool`, `string`,
`color`, enums, objects, collections and drawings (**verified** by
`crates/pinewasm_compiler/tests/max_bars_back_calls.rs`). A `bool`, `string`,
`color` or enum literal or constant, such as `color.red`, has no history and is
`E0209`, as it is with `[]`, and so is an object field of a type other than a
number. The ceiling is one for the whole program, so every numeric value is
accepted, literals and fields included, and does no harm.

A `var` made only of variables, operators, object fields and plain functions,
such as `close > open` or `str.format_time(...)`, is not computed, so it cannot
stop the run either. Any other `var`, such as a collection call
(`array.pop(flags)`, `array.get(flags, 0)`) or a `ta.*` call, runs once where the
call stands. The exception is a number outside
a function body, which is not computed whatever it is:
`max_bars_back(array.pop(prices), 9)` removes nothing there. When `var` calls a
function of the script, the statements in its body always run, and these rules
apply to its result expression.

## `request.security` and secondary contexts

`request.security(symbol, timeframe, expression, gaps?, lookahead?,
ignore_invalid_symbol?, currency?, calc_bars_count?)` runs an
`expression` against either a **higher-timeframe (HTF) view of the chart's own
feed** or a host-provided external-symbol series. A host may provide full
same-symbol requested bars in `MarketData::request_bars`; when it does, their
OHLCV and history take precedence over chart-bar aggregation. Otherwise the
runtime resamples the chart feed. Because this VM is
network-free (see the invariants above), it does not fetch a second data feed
itself. For `syminfo.ticker`/`syminfo.tickerid`, it uses the honest **same-feed
resampling** design: the chart's [`MarketData`] is aggregated into HTF buckets
along the shared time axis, the `expression` is evaluated per HTF bucket over
the resampled bars, and the per-bucket results are mapped back onto the chart
bars honoring `gaps` and `lookahead`. For a fixed request of another literal
symbol, a plain OHLCV/derived `expression` folds to the host selector
`security/<symbol>/<timeframe>/<source>` and reads `MarketData::request_data`
directly, defaulting to `na` when the host does not provide the series.
The timeframe may also be `timeframe.period`, an empty string, or an unchanged
ordinary alias. Those forms use `MarketData::timeframe` at run time, including
in external-symbol host selectors. On the chart's own feed they read the
chart's own bars, one requested bar per chart bar. Direct string inputs, including
`input.timeframe()`, use the selected host override on each run; an empty
selection is chart-relative and reads the chart's own bars. A const-qualified nonempty string alias
retains its literal selector. Both arguments may also be strings that the run works
out from inputs and the chart's own properties; the
[section on them](#symbols-and-timeframes-that-are-worked-out-in-the-run) has the
rules. For these fixed forms the VM resolves a symbol and a timeframe
once per run for each compiled read (a tuple request has one read per element),
when that read first runs; it never freezes the default input choice at compile
time. Each resolved host selector counts against the VM memory limit once.
For a [price selected on each execution](#prices-selected-on-each-execution)
the symbol and timeframe can change from bar to bar.

**Fixed price requests.** The analyzer (`analyze_security_call`) validates
the arguments and the compiler emits the
`READ_SECURITY { selector, source, htf_seconds, gaps_on, lookahead_on }` opcode
(see docs/ir.md); the VM (`Vm::read_security`) either resamples the feed once
per same-feed site (memoized per run), evaluates the requested builtin series
over each HTF bar, and back-maps the result via
`Resampled::map_to_chart_bars`, or reads the host table for an external
selector.

- **Resampling / OHLCV aggregation.** Fixed-width requests follow the
  exchange clock (`syminfo.timezone`), not the feed's first bar: a width
  under a day walks from local midnight and restarts every day, so `60`
  buckets open on the hour and `240` buckets at 00:00, 04:00, ... whatever
  bar the feed starts on. On a day session they walk from the session's open
  instead (see [Exchange time zones and sessions](#exchange-time-zones-and-sessions)). A width of a day or more, such as `7D`, walks from
  local midnight of the first bar's day. `W` requests use the declared
  trading week's start, with Monday as the default. Multiweek blocks use
  the annual restart of the corresponding shifted Monday calendar. Host `tradingDay` date identities are used
  without a second timezone conversion; without them each bar has the day
  described in [Exchange time zones and sessions](#exchange-time-zones-and-sessions).
  Only the bars that the run executes are grouped, so `max_bars` leaves the
  later ones out of a request too
  (`a_request_groups_only_the_bars_of_the_run`). Aggregation is **open = first, high = max,
  low = min, close = last,
  volume = sum** (`five_daily_bars_aggregate_into_one_weekly_bucket`).
- **`gaps`.** `barmerge.gaps_off` (default) repeats the last completed HTF value
  on intermediate chart bars. `barmerge.gaps_on` emits when a requested bucket
  first becomes visible: at confirmation with lookahead_off, or at the first
  chart bar of the bucket with lookahead_on. Other chart bars yield `na`, or
  `false` for a bool
  (`security_close_weekly_gaps_off_lookahead_off_repeats_completed_htf_close`,
  `security_close_weekly_gaps_on_yields_na_between_closes`).
  The setting can also be a constant that the compiler works out: a name for it, a `?:` with
  a condition that it works out too, or the result or a parameter of a function that holds
  these (`constant_settings_equal_the_ones_written_in_the_call`). The same is true of
  `lookahead`. **Validation** below names the limits.
- **`lookahead`.** `barmerge.lookahead_off` (default) exposes only COMPLETED HTF
  buckets — no future leak; `barmerge.lookahead_on` exposes the still-forming
  bucket's final value on its earlier chart bars and therefore **REPAINTS**, as
  demonstrated on the boundary bar
  (`security_close_weekly_lookahead_on_repaints_forming_bucket`). Lookahead-on
  is a repaint hazard and is kept as a supported option.
- **HTF aggregation of derived series.** `hl2` (and the other derived averages)
  use the bucket's aggregated high/low/close, not a single chart bar
  (`security_hl2_weekly_aggregates_high_low_across_the_bucket`).
- **Validation.** The symbol must be a chart-feed alias, a constant, or a string
  that the run works out. The chart-feed aliases
  (`syminfo.ticker`/`syminfo.tickerid`; `security_ticker_alias_is_accepted`) use
  same-feed resampling. Any other literal symbol is a host-backed external
  selector (`security_external_symbol_reads_host_request_data`); a missing host
  table reads `na` (`security_external_symbol_defaults_to_na_without_host_data`).
  A requested timeframe lower than the chart's is a same-feed runtime error
  (`security_lower_timeframe_is_a_clean_runtime_error`). `gaps` and `lookahead` each take
  [values of a type of their own](language-support.md#merge-settings-of-requests)
  (`merge_modes_have_types_of_their_own`): text, another type and the other setting are
  `E0205`, and a value that changes from bar to bar, or in a loop around the call, is
  `E0206`. Pine also takes a choice by an input or by a property of the chart here.
  PineWASM does not: a setting that is not known when the script is compiled is `E0242`.
  That includes a variable that `:=` assigns to, the value of an `if` or a `switch`, a
  component of a tuple, and a `var` passed to a function, also where they hold only
  constants. A condition is not worked out either when it calls most built-in functions,
  such as `str.length()`, `math.round()` or `na()`, also with constant arguments
  (`a_choice_that_the_compiler_does_not_know_is_refused_in_security_only`). `gaps`
  and `lookahead` are honored only for same-feed requests. A host-backed
  external price uses the default merge modes. Requesting either as `_on`
  for a plain price of an external literal symbol is
  rejected (`E0242`, `security_external_gaps_on_is_e0242`,
  `security_external_lookahead_on_is_e0242`) rather than silently ignored;
  their `_off` defaults may still be passed explicitly
  (`security_external_explicit_off_flags_are_accepted`).
- **Secondary-context EMA.** `ta.ema` over a requested price source runs with
  independent smoothing state on the resampled bars; history such as
  `ta.ema(close, 2)[1]` reads the previous requested bar. Same-feed compounds
  resolve `input.source` and `input.int` length overrides once per run before
  resampling, including lengths calculated from int inputs (`n * 2`,
  `a + b`, `math.max(n, 1)`, an alias or helper parameter) and the length of
  `ta.atr`. An expression with any other calculated length, such as `n / 2`, runs
  as a [program](#requested-expressions-that-run-as-programs), which follows the
  inputs too. In the end of a `for`, or in a loop that changes what the
  expression reads, it cannot, and keeps the default, with `W0010`. A
  request for another symbol reads a host series chosen by a fixed selector,
  so a calculated length there keeps the value the defaults give and the
  compiler reports `W0010`. A symbol that the run works out can be either. When it is
  the chart's own, a length such as `n * 2` follows the inputs. One such as `n / 2`
  keeps the default or is `E0244`, because this request cannot run as a program.
  Cross-script plot selections cannot be resampled and return an
  explicit runtime `Unsupported` error.
- **Trailing parameters.** `ignore_invalid_symbol` must be an `input bool` or
  weaker (`E0206`) and has no other effect. In the Pine reference, `false`, the default,
  stops the run with an error if the symbol is not found. PineWASM cannot tell
  an unknown symbol from one that the host sent no data for. So `false` does not
  stop the run, and a missing host series evaluates to `na`. This network-free
  runtime has no FX conversion stage, so `currency` accepts only
  `currency.NONE`. Any other value is rejected with `E0242` instead of being
  silently ignored. `calc_bars_count` [limits the
  history](#limiting-the-history-of-a-request) that a request of the chart's own
  symbol reads.

**Assumed simplifications** (this VM's own choices):

- **Host-provided external feeds.** Fixed requests for external prices use
  `security/<symbol>/<timeframe>/<source>` series. For a
  [per-execution price](#prices-selected-on-each-execution), a host can also
  supply OHLCV bars. The VM never synthesizes or fetches external data.
- **Same-feed timeframe ordering is runtime data.** The analyzer validates a
  sane constant string. The VM checks
  same-feed requests against the actual `MarketData::timeframe` and
  raises `SecurityTimeframeBelowChart` if the request would aggregate down.
- **Calendar units differ from fixed widths.** `W` and `M` use calendar
  buckets; `7D` and `30D` remain fixed-width. Newly compiled constant `W`
  requests retain their unit in the existing serialized timeframe-expression
  lane; selected inputs and `timeframe.period` resolve that unit per run.
  Bytecode that stores seconds alone keeps its fixed-width meaning.
  Cache keys include calendar identity to prevent equal-duration requests
  from sharing results (`security_calendar_week_preserves_unit_and_distinct_memo_keys`).
- **Authoritative clocks control publication.** Supplied `requestTimeClose`
  lanes defer a requested bucket until its closing instant is reached by a
  chart close, or until the first supplied bar after that instant. A partial
  final bucket remains unconfirmed. OHLCV aggregation and publication indices
  are distinct.
- **Missing intraday trades.** For a higher intraday request without
  `requestBars` or `requestTimeClose`, a gap before the bucket closes delays
  `lookahead_off` publication until the next available chart bar. The new
  bucket wins if both values become available together. With no successor,
  the final chart bar still shows its developing bucket. A supplied request
  clock is needed to leave a partial tail unconfirmed. On a continuous feed,
  the observed first trade can be late. For an unshifted higher intraday
  bucket on the supplied chart, `time()` reports that trade and `time_close()`
  stays on the exchange grid, ending no later than local midnight.
- **`lookahead_on` repaints**; it is deterministic here but
  still leaks the forming bucket's close backward.

### The CFTC code of a symbol

`request.security(symbol, "", syminfo.cftc_code)` is the one request with a text
result. Scripts use it to look up the code of a futures symbol. The host supplies
the code of the chart's symbol only, so the request gives that code when `symbol` is
the chart's own, and `na` for every other symbol
(`a_request_reads_the_cftc_code_of_the_charts_symbol_alone`).

- The symbol is the chart's own when it is `""`, or exactly `syminfo.tickerid`,
  `syminfo.ticker` or `syminfo.prefix + ":" + syminfo.ticker`. A name that the script
  writes out counts as well. It can be another symbol on each call
  (`the_symbol_of_a_cftc_code_request_can_change_in_the_run`).
- A symbol that is `na` for the whole run is the chart's own, as for a price. One that
  is read on each call and is `na` there, such as `names[1]` on the first bar, gives `na`.
  A price stops the run at that point
  (`a_symbol_without_a_value_gives_no_cftc_code`).
- In a loop the request always reads the present symbol, also where the loop changes it
  below the call. A price with a fixed symbol [keeps the one from before the
  loop](#requests-in-loops)
  (`a_loop_can_change_the_symbol_of_a_cftc_code_request`).
- The expression must be exactly `syminfo.cftc_code`, outside of a tuple, and the
  timeframe the chart's own: `""` or `timeframe.period`, which no loop around the call
  changes. Anything else is `E0244`
  (`a_cftc_code_request_keeps_the_other_rules_of_requests`).
- The end of a `for` does not hold it (`E0244`), as [any other newer
  request](#requests-in-loops). Work it out ahead of the loop
  (`the_end_of_a_for_holds_no_cftc_code_request`).
- It can stand in the expression of another request for the chart's own symbol, where it
  gives the same code (`a_request_can_hold_a_cftc_code_request`).

### Counting distinct requests

The [documented request limit](https://www.tradingview.com/pine-script-docs/writing/limitations/#request-calls)
depends on the user's plan. PineWASM has no account information and uses
the largest allowance, **64**. Repeating the same call on another bar
does not spend another request. Changing its symbol or timeframe can.

- The compiler reports `E0242` if unconditional plots require more than
  64 distinct calls. For example, summing 65 prices for different explicit
  exchange-qualified symbols exceeds the limit. The same request in an
  imported source counts separately. Tuple fields belong to one call, and a
  currency is a part of it.
- The VM also checks executed reads, including changing prices, changing
  names of data, and selectors supplied by inputs. It stops at the call that first establishes
  an excess (`Unsupported`). The counter starts afresh on each run of a
  prepared program. An untaken branch spends nothing. A missing host series
  can still count as a request.
- The count is a lower bound. A short ticker may name a fully qualified
  symbol. Equivalent period spellings such as `D` and `1D` share a count.
  Fixed reads of several fields in compiled code can represent one tuple,
  and distinct calculations in the same context can share a count. So do
  lower-timeframe requests of one timeframe that run as programs.
  Calls with ambiguous aliases, dependencies through loops and outputs
  other than plots can therefore go uncounted. The compiler does not
  enforce account-specific limits or the separate footprint allowance.
- A standalone WebAssembly module does not count. Its compiler refuses a
  script with requests for more than 64 different pairs of a timeframe and
  merge modes.

Discovering feeds and authorizing a live read still use exact host keys.
Even a discarded result can cause the VM to discover a feed. Neither an
alias nor a discarded result grants permission to open a new live pair.

### Prices selected on each execution

With dynamic requests enabled (the default), a `series string` can select the
symbol, the timeframe or both. A request can switch on successive bars or
between passes of a loop. Returning to a pair reads its value on the **current**
chart bar.

```pine
//@version=6
indicator("Alternating periods")
period = bar_index % 2 == 0 ? "1W" : "2W"
plot(request.security(syminfo.tickerid, period, close))
```

The interpreter supports one unmodified price source here — `open`, `high`,
`low`, `close`, `volume`, `hl2`, `hlc3`, `ohlc4` or `hlcc4`. Tuples, history
reads such as `close[1]` and calculations such as `close + 1` are `E0244`, and so
is a source input (`input.source`), whatever its default is. Only a
symbol known at compile time to mean the chart can use `barmerge.gaps_on` or
`barmerge.lookahead_on`. Other symbols give `E0242` with either mode on.
Setting `dynamic_requests = false` also makes a changing selector `E0242`.
Selectors that can be worked out before the run keep the
[rules below](#symbols-and-timeframes-that-are-worked-out-in-the-run) and take any
expression. A string that stays the same but is not built from those forms, such as
the value of an `if` or `str.upper(timeframe.period)`, is read at each call like a
changing one. So is one from a text function on constants, such as
`str.upper("nasdaq:aapl")`
(`a_request_reads_a_text_from_a_call_each_time_it_runs`).

**Choosing the data.** An empty period or `timeframe.period` selects the chart
period. A missing (`na`) string operand or an invalid timeframe stops the run
at the affected bar with `Unsupported`. Use positive minutes or an `S`, `D`,
`W` or `M` period. A duration over 36,600 days exceeds the VM limit.
Use the exact spelling of each key when supplying data, including `D` versus
`1D`.

- An explicit chart symbol such as `syminfo.tickerid` uses the chart's
  [resampling rules](#requestsecurity-and-secondary-contexts). A timeframe
  below the chart timeframe fails with `SecurityTimeframeBelowChart`.
- For a named symbol or one selected at execution, the VM looks first for
  `security/<symbol>/<timeframe>/<source>` in `MarketData::request_data`.
  That series is already aligned to chart bars. Next it looks for
  `MarketData::request_feeds[symbol][timeframe]`. A chart bar reads the newest
  of these bars that has closed by its own close, so gaps and lookahead are
  off. Another symbol can trade while the chart is closed: a bar that closes
  in such a gap waits for the next chart bar, unlike one of `request_bars`,
  which holds the chart's own symbol. A series for `close` can therefore override the supplied bars
  while `high` still comes from those bars.
- If neither exists, a selected string equal to `""` or a chart name
  (`syminfo.tickerid`, `syminfo.ticker` or `syminfo.prefix + ":" + syminfo.ticker`)
  uses the chart. A nonempty literal name stays external even if it spells
  the chart's name. A missing external feed gives `na`.

**Host bars.** `request_feeds` (`requestFeeds` in JavaScript) maps each
nonempty symbol to a table of timeframe strings and `RequestTimeframeBars`.
It serves only these per-execution prices. `request_bars` remains the separate
table for the chart symbol. Every supplied feed is validated before execution,
even if unused. Its timeframe must be at least the chart's. The opening and
closing times (epoch milliseconds) and five finite OHLCV arrays must have the
same nonzero length. Openings increase strictly, each close follows its open,
and bars cannot overlap. A violation gives `MalformedMarketData` with the
symbol and the timeframe. The bars need not cover the chart: a read is `na`
before the first of them has closed, and keeps the last one after its close.

Send the time at which each bar really closes. A `1D` chart with session hours
closes with its session, so a feed whose bars close 24 hours after their open is read
one chart bar later: at 16:00 its bar of that day has not closed yet
(`a_daily_chart_reads_the_bars_that_closed_by_the_end_of_its_session`).

**Discovery.** `RunResult::requested_feeds` lists distinct symbol and timeframe
pairs in historical first-use order across all dynamic reads. An explicit chart
symbol or empty symbol is reported under the chart's ticker ID, which can be
empty without symbol metadata. A chart period uses `MarketData::timeframe`.
Other strings keep their spelling. A
`RequestedFeed` has `supplied = true` if every price requested for the pair
resolved to chart or host data. A sample can still be `na`, for example before
the first completed bar. A single missing price makes the pair `supplied = false`.
Supply the missing bars and [rerun the same program](browser.md#supplying-feeds-on-demand)
from the start. New values can change later selections. The VM never fetches
data. A run allows at most 4,096 distinct reported pairs, including chart
pairs. The next pair raises `Unsupported`. The usual memory and execution
budgets also apply.

**Realtime.** Each instruction can reuse only the symbol and timeframe
strings it saw together on historical bars. A new pair raises `Unsupported`
on a realtime bar, even if the host supplied it or another instruction already
used it. A pair missing in history stays missing for that run.
Rebuild the full snapshot to change the supplied feeds or to append
a bar with a nonempty `request_feeds` table. A strategy replaying historical
ticks with `calc_on_every_history_tick` cannot read these host bars or a
premerged series through this instruction.

### Symbols and timeframes that are worked out in the run

The symbol and the timeframe of `request.security` may be strings that are fixed
for the run, but not known when the script compiles:

```pine
slower = request.security(syminfo.tickerid, timeframe.from_seconds(timeframe.in_seconds() * 4), close)
tether = request.security("BINANCE:" + syminfo.basecurrency + "USDT", timeframe.period, close)
chosen = request.security(input.symbol(""), timeframe.isintraday ? "1D" : "1W", close)
```

**What they are built from.** Both arguments, and every part of them, take the
same expressions (`a_symbol_and_a_timeframe_share_one_grammar`):

- string, int and bool literals, and `na`;
- inputs that give a string, an int or a bool, `input.time` included;
- the `timeframe.*` and `syminfo.*` strings, ints and bools that are the same on
  every bar (`the_request_properties_are_the_ones_fixed_for_the_run` lists them).
  Floats, such as `syminfo.mintick`, and what analysts publish, such as
  `syminfo.recommendations_buy`, stay out;
- `+` of strings; `+`, `-`, `*`, `%` and signs of ints; `==`, `!=`, `<`, `<=`,
  `>`, `>=`; `and`, `or`, `not`; `?:`;
- `str.tostring` of an int, `math.max` and `math.min` of ints,
  `timeframe.in_seconds` with or without an argument, and
  `timeframe.from_seconds`.

A variable stands for its value when it is declared with `=` and not changed
before the request, and so do parameters and functions that return such a value, in
an arm of `?:` as well (`a_function_stands_for_its_value_in_an_arm_of_a_choice`).
A `switch` is followed when each arm is a single value and it holds only
constants and inputs, with operators, `math.max` and `math.min`
(`a_switch_is_followed_when_it_holds_only_constants_and_inputs`). An `if` value is
not. Write any other choice with `?:`. A string outside these forms is
[read each time the call runs](#prices-selected-on-each-execution), which
allows only a price, and is `E0242` with `dynamic_requests = false`. An expression that nests more than
127 levels deep in the compiled program, or takes more than 64 KiB there, is
`E0242` as well.

**What they give.** The VM works the string out when the request first runs, with
the operators and functions that the script's own code runs, and keeps it for the
run (`a_request_works_out_the_string_that_the_script_has` compares random ones
with the script). There are three outcomes:

- a string;
- `na`, which stands for the chart's own timeframe, with every symbol, and for the
  chart's own symbol;
- none, when an int overflows, when `%` divides by zero, when the text is longer
  than 64 KiB, or when a stored program holds something that this runtime does not
  know. The script has `na` for such an int. The request does not read another
  timeframe or symbol for it: the run stops with `InvalidProgram` on the bar that
  reads the request (`a_string_that_cannot_be_worked_out_stops_the_run`,
  `a_malformed_tree_stops_the_run`).

**The timeframe.** A worked-out timeframe reads what the literal with the same
text reads (`a_worked_out_timeframe_reads_what_the_literal_reads`), with one
difference on the chart's own symbol. `na`, `""`, and a timeframe that uses a
property of the chart and names the chart's own, such as
`timeframe.from_seconds(timeframe.in_seconds())` or a choice that gives
`timeframe.period`, read the chart's own bars, as `timeframe.period` does.
`timeframe.in_seconds` of a string that is empty in the run counts as a
property of the chart here. A
timeframe names the chart's own when it has the same length and the same calendar
unit, as `"1D"` has on a chart `D`. A literal, an input and a choice among them
that name the chart's period read the chart's own bars too
(`a_worked_out_timeframe_that_names_the_charts_own_reads_its_bars`), unless the
host supplies `requestBars` or `requestTimeClose` for that timeframe.

**The chart's own symbol.** A worked-out symbol is the chart's when it is `na`,
`""`, or exactly `syminfo.tickerid`, `syminfo.prefix + ":" + syminfo.ticker` or
`syminfo.ticker`. The request is then the one for `syminfo.tickerid`: it has
the same values, live ticks and errors, and costs the same instructions and
memory (`a_symbol_that_turns_out_to_be_the_charts_reads_the_chart`,
`a_request_for_the_charts_symbol_costs_the_same_however_it_is_named`), with two
exceptions. The copy that an optimized script keeps of its own instructions is
larger, by the text of the symbol. And a length that is calculated from inputs is
checked when the request first reads the chart's bars, and reserves no memory for
the whole run, because another symbol may not need the length. For
`syminfo.tickerid` both happen before the first bar, except for the length of
`ta.ema` and for an expression that runs as a
[program](#requested-expressions-that-run-as-programs), which wait for the request
there as well. The names are compared as they are. On the chart
`NASDAQ:AAPL`, `nasdaq:aapl` and `BATS:AAPL` are other symbols. A name that the
script writes out, or builds from constants alone, is always the host's, also
when it is the chart's own; write `syminfo.tickerid` for the chart
(`only_the_charts_exact_names_read_the_chart`). `timeframe.in_seconds` of an empty
string is no constant here, because it is the chart's length
(`a_symbol_chosen_by_the_length_of_an_empty_timeframe_is_worked_out`).

**Which series is read.** The request takes the first of these that there is:

1. the host's series for the worked-out symbol, also when that is the chart's own
   (`a_series_that_the_host_supplies_is_read_before_the_charts_bars`);
2. when the symbol is an input itself, the host's series for the default of that
   input. The program names no other symbol, so a host that does not follow the
   input supplies this one, whatever the run selects
   (`a_symbol_input_reads_the_symbol_that_the_run_chooses`). A series that another
   request of the script asks for in the same run is there for that request, and is
   not read here (`a_default_does_not_stand_in_when_a_request_asks_for_its_series`).
   The VM works out the fixed names once and counts them against its memory
   limit. It also skips this fallback for a price source that a per-execution
   request in the program could read from a host symbol
   (`a_default_cannot_stand_in_for_a_different_feed_requested_dynamically`).
3. the chart's bars, when the symbol is the chart's own;
4. none: `na`.

The key of a series in `MarketData::request_data` is
`security/<symbol>/<timeframe>/<source>` for a price and
`security_expression/<symbol>/<timeframe>/<gaps>/<lookahead>/<expression>` for
an expression. A price with `gaps` or `lookahead` on has the name of an
expression, such as `gaps_on/lookahead_off/s5:close`, so that the host learns
the modes (`every_form_of_a_request_asks_for_the_same_name`). `<symbol>` and
`<timeframe>` are the worked-out strings as they are
(`a_host_series_has_the_timeframe_that_the_string_gives`). Where the timeframe is
`na` or `""`, or `timeframe.period` in the call itself, `<timeframe>` is
`MarketData::timeframe`. The program does not hold these strings, but what they are
worked out from.
[How a host learns the names](browser.md#series-for-symbols-that-are-worked-out-in-the-run)
is in the browser guide.

**The expression.** The symbol can be another one than the chart's, so the
expression must be one that a host can evaluate as well. Any other is `E0244`.
On the chart's own bars a length that the program can carry, such as `n + 1` or
`n * 2`, follows the inputs, and one outside its range stops the run. In a host's
series it keeps the value that the inputs' defaults give, whatever the run selects,
and so does a length such as `n / 2` on any bars. The compiler warns with `W0010`
(`a_calculated_length_counts_only_when_the_chart_is_read`).

**Loops.** A fixed request keeps its symbol and timeframe for the run, so it reads
the same series on every pass of a loop. These have the value from before the
loop, also when the loop changes a variable of them
(`a_loop_keeps_the_value_that_an_older_form_had_before_it`):

- a literal or `na`, or what the compiler works out from literals with operators and
  `?:`; an input; `timeframe.period` as the timeframe; and as the symbol the chart's own,
  `syminfo.tickerid` or `syminfo.ticker`, and `syminfo.basecurrency` plus a literal in the
  call;
- a string built from string literals and inputs with `?:` or a `switch`, `+`, and
  `str.tostring` of ints with `+`, `-`, `*`, `%` and signs, and a choice with `?:` or a
  `switch` among string literals, inputs and `na`. What decides these choices is built
  from string and bool literals, inputs and `na` with `?:`, `==` and `!=` alone.
  `input.time` does not count as an input here.

For every other string, a loop around the request that changes a variable of it is
`E0242`, also when the request is in a function that the loop calls
(`a_loop_may_not_change_what_a_new_form_reads`). Such a string uses a property of the
chart or an `input.time`, compares or chooses ints, compares a joined string or a
`str.tostring`, can be `na` and has a `+` or a `str.tostring`, uses `and`, `or` or `not`,
calls `math.max`, `math.min`, `timeframe.in_seconds` or `timeframe.from_seconds`, or has an
arm of `?:` that calls a function with a parameter or a local variable. A choice that
literals alone decide can count as the arm that it takes.

The loop may change what decides whether the request runs, such as `best` in
`if na(best)` around it. That does not count as a variable of the string
(`a_loop_that_does_not_change_the_string_is_accepted`).

The end of a `for` holds no request with such a string (`E0242`,
`the_end_of_a_for_holds_no_new_form`), for the reason that [Requests in
loops](#requests-in-loops) gives. The request has the same value on every pass, so make
it ahead of the loop, and use its result in the end:

```pine
hours = timeframe.from_seconds(timeframe.in_seconds() * 12)
float level = request.security(syminfo.tickerid, hours, close)
int passes = 0
for i = 0 to (level > open ? 2 : 1)
    passes += 1
```

Published versions also refuse `gaps` and `lookahead` for a price whose symbol the run works
out, whatever its strings are, and for a tuple with such a price. So no loop around such a
request may change what its expression depends on, and the end of a `for` does not hold one.
Both are `E0244`, with the same two tests.

### Compound sub-expressions

A COMPOUND higher-timeframe `expression` — anything beyond a plain price series,
e.g. `ta.sma(close, 2)` or `(high + low) / 2` _inside_ `request.security` — is
**executed** by a _secondary context_ over the resampled bars, not rejected.
The analyzer lowers the checked sub-expression into a compact, serializable
`HtfExpr` tree carried by the `READ_SECURITY_EXPR` opcode. At run time the VM
resamples the feed once, walks the tree over the HTF bars in bucket order with
its **own per-context `ta.*` state** (independent of `main` — a length-2 SMA
tracks the _weekly_ closes 106/113/118, not the daily closes; asserted in
`security_compound_sma_executes_over_weekly_closes`), producing one value per
bucket, then maps back per chart bar through the same `gaps`/`lookahead`
back-mapping as the plain-series path. The whole back-mapped series is memoized
per site per run. `na` propagates through arithmetic. A comparison yields
`1.0`/`0.0` (the secondary context is float-typed), and `0.0` when an operand is
`na`, so `(close[1] > 1) == (close > 1)` compares two bools on the first requested
bar as well.

**Verified subset.** OHLCV/derived price reads; int/float literals; unary neg;
binary arithmetic (`+ - * / %`) and comparison (`< <= > >= == !=`); the
slot-based `ta.sma`/`ta.change` and engine-backed `ta.ema`/`ta.hma`/`ta.vwma`
(and `ta.macd` with constant lengths in a destructured request, rewritten into
`ta.ema` trees as described below), including direct
`input.source` and `input.int` selections on the same feed, plus unchanged
ordinary numeric declarations whose initializer is supported in the secondary
context; and requested-timeframe
history over any supported subtree through a dedicated `HtfExpr::History`
site. History offsets can be literals or compile-time-known non-negative
integer expressions and index HTF buckets, not chart bars. Direct integer-input
offsets, including unchanged aliases and forwarded helper parameters, use
`HtfExpr::HistoryInput` and bind to the selected value before evaluating each
run's secondary context. An offset past the most history of its source raises
`HistoryBufferLimitExceeded`; negative selections read `na`, following the current VM chart-history contract.
Input arithmetic and numeric casts bind per run and preserve fractional
division until index consumption, which rounds down. Of the offsets that vary with the bars, the tree
holds only a choice between two constants by `barstate.isrealtime`, as in
`close[barstate.isrealtime ? 1 : 0]`
(`security_input_history_binds_selected_offset_in_direct_and_nested_helpers`,
`input_history_round_trips_and_rejects_malformed_bindings`)
(`security_compound_history_offset_reads_prior_htf_bar`,
`security_compound_history_offset_applies_to_a_ta_result`,
`security_compound_history_offset_folds_a_simple_int_expression`). `gaps`/
`lookahead` are honored for compound expressions exactly as for plain series
(`security_compound_change_gaps_on_emits_only_on_bucket_close`,
`security_compound_sma_independent_state_lookahead_on`).

The tree works with floats. An int that it holds is made of constants, as `length` is in
`request.security(syminfo.tickerid, "60", length) > 3` after `length = 5`, and its value
becomes an int again. On the chart's own symbol an int runs as a
[program](#requested-expressions-that-run-as-programs) when it divides, when a part of it
can be 2^53 or more in size, or in a tuple (`a_constant_int_can_be_requested`). An int that
a function reassigns or adds up in a loop is worked out when the script compiles. It counts
as divided when that gives a fraction. For another symbol an int that divides or has a part
of that size is refused (`E0244`), because the host works with floats.
The size check also applies to integer arithmetic inside a comparison or
a float result. For example, `(9007199254740993 - 9007199254740990) * 1.0`
must subtract the integers before converting the difference to a float.

Float/boolean tuple expressions and tuple-returning helpers can be destructured from
`request.security`. Each component uses the same requested symbol, timeframe,
and merge modes, with its own secondary state and requested-timeframe history.
An inlined helper's immutable numeric local initializers are re-evaluated in
that context; its prefix is not run on chart bars. Bounded pure helper loops
can also expand into this requested-context expression: numeric accumulators,
constant `math.pow` weights, and the cardinality of a local `array.from` are
supported. Expansion is capped at 256 total loop iterations, 32,768 nodes,
and depth 96. Loops follow the chart's direction rule: an explicit `by` step
is a positive magnitude and the initial bounds choose the direction. A body
outside these bounds, with a zero or negative step, an unknown bound,
persistent state or history on a variable that its loop changes, is not
expanded: on the chart's own symbol it runs as a
[program](#requested-expressions-that-run-as-programs), and for another symbol
it is `E0244`. Boolean tuple components preserve their type
and use false values during missing history. The tuple shape
`[estimate[1], estimate[1] > estimate[2], estimate[1] < estimate[2]]`
is covered by `htf_pure_helper.rs`. External tuples use a
separate host selector for each component. Tests cover weekly open/close/SMA,
input length overrides, component order, history, and missing external lanes
(`security_tuple_function_reevaluates_each_component_in_requested_context`,
`security_literal_tuple_preserves_component_order_and_history`,
`security_tuple_external_components_use_distinct_host_lanes`).

The tree has no variables, so each read of one is replaced by the variable's
value. The tree of an expression, or of one component of a tuple, may be at most
200 levels deep (`MAX_REQUEST_EXPANSION_DEPTH`) and take at most 65,536 steps to
expand (`MAX_REQUEST_EXPANSION_NODES`), whether its variables are declared in
the script or in a helper. A read and an operator each count one level, so a
chain such as `v1 = v0[1] + close`, `v2 = v1[1] + close`, ... holds up to 99
links. A variable read twice is expanded twice. Each statement of a helper is
expanded under the same limits. On the chart's own symbol a larger expression
runs as a [program](#requested-expressions-that-run-as-programs), which keeps
its variables. The rules for programs then hold for it, so in the end of a `for`
it is `E0244`, for example ([Requests in loops](#requests-in-loops)). For
another symbol, and for one that the run works out, it is `E0244` ("expression
is too large once its variables are replaced by their values"). The compiler may
work out the constants of a helper first, which then count as one value. The
depth limit keeps the compiler inside its stack, and the step limit bounds the
work for one tree (`crates/pinewasm_compiler/tests/request_expansion_limits.rs`).

The trees of all `request.security` calls of a script together may hold at most
1,048,576 nodes once expanded (`MAX_REQUEST_NODES_PER_SCRIPT`), counting every
tuple component, history offset and length formula. A request for a symbol that
the run works out counts twice, because it has one tree for the chart's symbol
and one for another. A request that goes over runs as a program on the chart's
own symbol, where the rules for programs allow one, and is `E0244` ("expressions
are too large together") for another symbol and for one that the run works out
(`crates/pinewasm_compiler/tests/compile_resource_limits.rs`).

The work to expand them has a limit too: 8,388,608 steps for the whole script
(`MAX_REQUEST_STEPS_PER_SCRIPT`). Every statement of a helper is expanded again
for each request, also one that the result does not use, so many such lines cost
steps without adding a node to a tree. A request that needs more steps after
that runs as a program on the chart's own symbol, under the same rules, and is
`E0244` ("take too much work together") for another symbol and for one that the
run works out (`crates/pinewasm_compiler/tests/compile_resource_limits.rs`). It
is `E0244` as well where a program is not allowed, such as in the end of a `for`.
A request for a plain price such as `close` needs none.

`ta.macd` called directly as the expression,
`[m, s, h] = request.security(sym, tf, ta.macd(source, fast, slow, signal))`,
is rewritten by the front end into the `ta.ema` trees that define it: the line
`ta.ema(source, fast) - ta.ema(source, slow)`, the signal
`ta.ema(line, signal)` and the histogram `line - ta.ema(line, signal)`, each
its own component tree with its own state. No new runtime node is involved.
On each route the values equal the hand-written `ta.ema` form bit for bit,
warm-up `na` and `na` bars in the feed included. With a plain series source
such as `close`, the interpreter and the standalone module agree, and on the
chart's own timeframe they equal the chart's `ta.macd` while the line stays
finite (`crates/pinewasm_compiler/tests/request_ta_macd.rs`,
`crates/pinewasm_aot/tests/request_ta_macd.rs`). Only that direct form with
constant lengths is rewritten. On the chart's own symbol the other forms run as
[programs](#requested-expressions-that-run-as-programs): input lengths, a
chart-level `ta.macd` component read through a request, and a helper that
destructures or returns the tuple. A request for another symbol cannot take
input lengths (`E0244`). There, a length that divides, rounds or casts
an input is rewritten like a constant and keeps the value that the input's default
gives, with `W0010`.

**Assumptions.** Boundary alignment, calendar weeks and months, and `lookahead_on` repaint
carry over unchanged from the plain-series path above. Each moving average warms up
on higher-timeframe buckets according to its own TA engine rule; HMA needs its
outer weighted window after the source window fills. VWMA weights by resampled
bucket volume, not chart-bar volume.

**Outside this subset.** On the chart's own symbol, an expression that the tree
cannot hold runs as a program of its own (next section). For another symbol the
host evaluates the expression, which it finds by a selector that names the tree:
constructs outside the subset and an input-selected source or history offset are
`E0244`, and a length from an input is `E0244` or keeps its default (`W0010`).
The same holds for a symbol that the run works out, because it can be another one.

### Requested expressions that run as programs

On the chart's own symbol, an expression that the tree above cannot hold is
compiled into a program of its own (`READ_REQUEST_PROGRAM`), and so is every request with
a [`calc_bars_count`](#limiting-the-history-of-a-request). The first group covers
conditional expressions, `and`/`or`, `math.*`, `nz` and the other pure functions,
every `ta.*` function, and functions with statements: `if`, `switch`, loops,
reassigned and `var` variables, collections and objects.
The same engine runs the program on the requested bars, so a request has the
values that the same code plots on a chart of that timeframe
(`crates/pinewasm_compiler/tests/request_programs.rs` compares the two, with every
`ta.*` function among them).

- **The code.** The program runs the statements before the call that the
  expression depends on, in the call's own block and in the blocks around it,
  and the operands of the expression from left to right, as the chart does. The
  conditions of those blocks do not decide whether it runs. A condition that
  changes an array, a matrix, a map or an object that the expression depends on
  is evaluated for that change, as it is on a chart: `if a.pop() > 0`, a
  `switch`, or a function that pops. Their other branch does not count, and
  neither does anything after the call, not even through a variable's history
  (`only_the_code_before_the_call_runs_on_the_requested_bars`,
  `the_blocks_around_the_call_run_without_their_conditions`,
  `what_a_condition_around_the_call_changes_counts_in_every_spelling`,
  `operands_of_a_requested_expression_run_left_to_right`).
- **The `ta.*` variables.** `ta.obv`, `ta.vwap` and the other variables have their
  value on each requested bar, one step for each of them, also in code that does not
  run on every requested bar. The chart calculates only those that it reads itself
  (`a_requested_expression_reads_the_value_of_the_requested_bar`,
  `crates/pinewasm_compiler/tests/bar_variables.rs`).
- **Changes that the program cannot run.** An expression is refused (`E0244`)
  when it depends on a collection or an object that the call's own statement
  changes to the left of the call, as in `a.pop() + request.security(...)` with
  `a.size()` as the expression, or `a.pop() > 0 ? request.security(...) : 0`. Put
  that change in a statement before this one. A function with more than one
  statement runs ahead of the statement that calls it, so what it changes counts,
  but not for a request in the offset of its own history, `pop(a)[...]`
  (`a_change_to_the_left_of_the_call_counts_or_is_refused`). An expression is
  refused as well when it depends on state that a chart changes once, in a `once`
  block or in the initializer of a `var` around the call
  (`state_that_the_chart_changes_once_is_refused`).
- **The code around the call.** It runs on the chart as it does around any other
  request: the same operands, in the same order and as often
  (`a_program_does_not_change_how_the_code_around_the_call_runs`).
- **What the code may change.** The chart does not run the expression. It can read
  the arrays, matrices, maps and objects of the script, where the code that makes
  them can run in a program: not one that holds a drawing, one that another request
  fills, or a `varip`. It can change those that it makes itself, a `var` of its own
  functions included
  (`a_request_leaves_the_chart_as_it_is`). One that may change a collection, an
  object or a drawing that the script holds outside of it is refused (`E0244`),
  wherever the request stands and however the change is spelled
  (`a_request_cannot_change_an_object_of_the_script`). A copy that has the same
  objects in it, of an array of objects or of an object with a collection or an
  object in a field, counts as the original. Where the compiler cannot tell a new
  object from one that the script holds, it refuses a change to it as well. So a
  function that collects some of the script's objects in a list of its own is
  refused, although it changes nothing of the script:

  ```pine
  above(array<Pivot> source) =>
      out = array.new<Pivot>()
      for p in source
          if p.price > close
              out.push(p)
      out.size()
  ```

  Counting the objects, or adding up their fields, needs no list and is accepted
  (`a_new_list_of_the_scripts_objects_counts_as_the_scripts`).
- **Pivot levels.** `ta.pivot_point_levels` takes its type, its anchor, its developing
  flag and its prices from the requested bars. The result of a request is a float, an int
  or a bool, not an array, so read the levels inside the expression, as in
  `ta.pivot_point_levels("DM", timeframe.change("1W")).get(0)`, or return several of them
  from a function as a tuple (`pivot_levels_are_calculated_on_the_requested_bars`,
  `weekly_pivots_can_be_requested_from_daily_bars`). On live ticks the requested bar runs
  again from where it started, so it closes a pivot period only once
  (`a_tick_does_not_close_the_period_that_the_tick_before_it_began`).
- **What it can read about its bar.** The prices and the volume, `bar_index`,
  `last_bar_index`, `time`, `last_bar_time`, the calendar fields of `time` such as
  `hour`, `timeframe.*`, `session.ismarket`, `session.ispremarket` and
  `session.ispostmarket` are those of the requested bars, as on a chart of that
  timeframe. `timeframe.main_period` stays the chart's timeframe. A request for
  `"1440"` is the same request as one for `"1D"`, so `timeframe.*` inside it are
  those of a daily chart (`the_main_period_stays_the_charts_in_a_request`).
  `time(timeframe)` and `timeframe.change(timeframe)` group the requested bars as
  that chart does
  (`the_calendar_of_a_request_is_that_of_a_chart_of_its_timeframe`).
- **Its session.** `session.isfirstbar`, `session.islastbar` and their `_regular`
  forms are refused (`E0244`). PineWASM works them out for the chart's bars and does
  not follow the sessions of the requested bars.
  `timeframe.change("1D")` marks each new day after the first requested day
  (`a_request_cannot_read_which_bar_of_its_session_it_is`).
- **Its trading day.** With the host's `tradingDay`, a requested bar has the trading
  day on which it opens, that of the first chart bar that it holds
  (`a_requested_bar_has_the_trading_day_on_which_it_opens`). A bar that the host
  supplies (`requestBars`) can hold no chart bar, or, unless it is a daily one, open
  before the first one that it holds. It then has the day that the chart bars
  before and after its open share, or, in a session of one period within one local
  day, the date on which it opens. Where neither tells it, as before the first chart
  bar of a session that opens in the evening, `time(timeframe)` and
  `timeframe.change(timeframe)` stop the run for a day, a week or a month above the
  requested timeframe, and name the bar
  (`a_requested_bar_has_its_trading_day_without_a_chart_bar_or_stops_the_run`).
- **The state of its bar.** `barstate.isfirst` and `barstate.islast` are true on the
  first and the last requested bar, and `barstate.isnew` on the first tick of one,
  unless the history opened it. As on the chart, the last bar of a history that live
  ticks follow is not `islast`. A requested bar is a realtime bar
  (`barstate.isrealtime`) when it holds a live chart bar, and it stays one for the
  code that ran on it. In a run over history none is, also not the last one. The
  tree above takes the same bar for a live one
  (`a_tree_and_a_program_take_the_same_bar_for_a_live_one`), but it counts earlier
  live bars as history: a value that it takes from them, as in
  `ta.ema(close[barstate.isrealtime ? 1 : 0], 10)`, is the one that a run over the
  same bars gives. Its `barstate.islast` is true at the end of every history.
- **`timenow`.** It is the chart's clock, which moves with each chart bar, also
  with one that has no trades (`a_request_reads_the_timenow_of_the_chart`), and
  with each clock that the host supplies (`a_request_reads_the_supplied_clock`). A
  live requested bar keeps the clock of its last chart bar, and one that ran as
  history has the run's clock, or else the close of the history's last bar. Once a tick
  has supplied a clock, `timenow[n]` counts requested bars (*assumed*). All this
  follows from the bars and the supplied clocks alone, so a
  program that has to run its bars again finds the same values
  (`a_closed_requested_bar_keeps_its_timenow`,
  `a_closed_requested_bar_keeps_its_supplied_clock`).
- **Requested closing times.** On the chart's own symbol,
  `request.security(syminfo.tickerid, "D", time_close)` reads the requested
  bar's closing timestamp. History offsets count requested bars. A
  chart-relative request uses the chart clock. For a named timeframe,
  `requestBars` and `requestTimeClose` provide authoritative closes, including
  early closes and sessions with breaks. Without either, PineWASM can derive
  the clock on a continuous UTC market open every day, with chart bars of a day or
  less aligned to a grid that evenly divides a day. The request can be a week or month
  interval, a day, or an intraday multiple of the chart width. An irregular
  bar or a trading day shifted from UTC needs a supplied clock. Where the
  clock is unknown the request stops with an error naming both host fields.
  For a timeframe other than the chart's own, a weekday-only schedule needs a host clock even if each session runs from midnight to midnight. Reading `time_close` does not change the bar on which
  the values of a request appear
  (`reading_the_close_time_does_not_change_when_a_price_appears`).
- **Confirmation and other clocks.** A timestamp alone does not tell which
  bar was confirmed. `time_close(...)`, `time_tradingday`, `barstate.isconfirmed`
  and `barstate.islastconfirmedhistory` in requested expressions still give
  `E0244` (`a_request_cannot_read_confirmation_states_or_project_other_clocks`).
  The bar before the one in progress is over. So this close of a 15-minute bar no
  longer changes. It is the same live, after a reload and in history:

  ```pine
  plot(request.security(syminfo.tickerid, "15", close[1], lookahead = barmerge.lookahead_on))
  ```

  The chart still reads the ends of its own bars. `time_close(timeframe)` there
  tells where the requested bar in progress ends. For an intraday timeframe that is
  on the exchange's grid, or at the end of a day session, also when the first trades
  of the requested bar are missing (`what_a_refusal_advises_is_right_on_every_bar`).
  A day, a week or a month ends on the exchange calendar. It does not know an early
  close.
- **Lengths.** A `ta.*` length follows the chosen inputs as on the chart. One that
  is checked when its call runs is checked there, so an input of 0 can turn off
  `n > 0 ? ta.sma(close, n) : close`, also as the default, and a call that is
  reached with an illegal length stops the script. An expression that a tree can
  hold runs as a program as well if the tree would keep a length at the value of
  the inputs' defaults, such as `ta.rsi(close, n / 2)`. A standalone module refuses
  it then, as it does every program
  (`a_request_for_the_charts_symbol_follows_the_input`,
  `a_request_that_a_loop_repeats_keeps_the_default`, `every_guarded_length_skips_and_follows_in_a_request`,
  `a_program_reads_a_calculated_length_when_the_call_runs`).
- **The result.** A float, an int or a bool, or a tuple of them. An int keeps the
  fraction of an `int / int`, as it does on the chart. An int travels as a float,
  and from 2^53 on a float does not hold every int. So the script stops on the chart
  bar that reads an int of 2^53 or more, or of -2^53 or less. A float has no such
  limit: `float(x)` gives the value that a chart plots
  (`an_int_that_a_float_does_not_hold_stops_the_run`). `gaps` and `lookahead` map
  the values back as above.
- **The state.** Each call has its own variables, history and indicator state. It
  runs when the request is first read, over all requested bars. On live ticks its
  engine is kept, with the state that the last requested bar started from. A tick
  runs that bar again when its prices, its bar state or a `timenow` that the
  program reads have changed, and any bar that opened since. The values are the
  ones of a live chart of the requested timeframe, also when the script does not
  read the request on every tick
  (`crates/pinewasm_compiler/tests/request_live_ticks.rs`).
- **The limits.** The program gets what is left of the script's own limits. Its
  instructions count on the chart bar that reads the request first, and after
  a live tick on that tick's bar. One request that does heavy work on many bars
  can therefore exceed `max_instructions_per_bar`. A program that starts again
  for a larger [history buffer](#max_bars_back-how-far-history-reaches) counts what
  it did until then toward `max_instructions_per_run` alone, and the strings it made
  until then do not count
  (`a_request_that_starts_again_keeps_the_limits_of_its_bar`). On a live tick such a
  new start runs all requested bars, and they count on that tick's bar. Any other live tick costs the requested
  bars that it runs, and one unit for each chart bar. A request that the tree holds
  costs only the chart bars since its last read. Its first read on a live tick costs
  every chart bar.
- **The kept engines.** Between live ticks they share `max_vm_bytes_per_run` and
  `max_collection_elements` with the script. Where their elements do not all fit, their
  garbage is freed first
  (`the_garbage_of_kept_engines_is_freed_before_an_engine_is_given_up`). Engines are then
  given up one after another until the rest fits, beginning with the one that was read
  last. A tick then runs the program of a missing engine from its first bar, to the same
  values, and the other engines go on
  (`a_kept_request_never_costs_a_session_its_memory`,
  `a_tick_starts_only_the_programs_anew_that_memory_does_not_hold`). A program that runs
  out of memory starts again when engines have made room, and what it did until then counts
  as well
  (`a_program_that_starts_again_for_want_of_memory_is_charged_for_both_runs`). While a
  program runs, it can hold more elements than the limit together with the script and the
  kept engines. When the tick is over, they are within the limit again.
  The VM updates totals when it takes an engine out, keeps it again or
  frees garbage. It remembers the last read and the order of earlier
  reads. So the work of a read does not grow with the number of kept engines, and
  garbage is looked for once in each
  (`live_ticks_with_thousands_of_kept_requests` checks the totals and the garbage).
- **The elements of a program.** It may hold as many as the script leaves of its limit
  when it first reads the request, whatever the other engines hold. So a program reaches
  the limit on the same requested bar in a session and in a run over the same bars. Where
  the script reads the request on every bar, the session stops on the tick at which the
  run would stop (`a_session_reaches_the_element_limit_where_a_run_over_the_same_bars_does`).
  Where it reads the request only on some bars, the session goes on until the next tick
  that reads it
  (`a_session_goes_on_until_the_tick_that_reads_the_request`).

  When the script first reads the request on a live bar, every tick of that bar works
  this number out again. The kept engine goes on with the new number
  (`a_tick_that_changes_the_elements_of_the_script_starts_no_program_anew`), unless the
  program has held more elements than that or its garbage could have been collected on
  other bars. Then the tick runs it from its first bar
  (`a_program_starts_anew_where_another_number_of_elements_would_have_counted`). When
  garbage is collected depends on this number less one, rounded down to five binary
  digits. So a few elements more or less in the script seldom matter. Where that would
  leave a program less than half of the room that is left, the number itself decides
  (`a_program_that_keeps_nearly_all_elements_is_not_collected_on_every_bar`).
- **The size of the code.** When a script compiles, its programs together may hold
  fewer than 262,144 expression nodes, where each has its own copy of the code that it
  depends on (`requests_that_repeat_too_much_code_are_refused`). The compiler also
  follows at most 65,536 changes to the left of calls, counted for each request and
  again for each call that a change is an argument of. Past that, an expression that
  reads a collection or an object with such a change to its left is refused
  (`a_statement_can_hold_many_changes_and_many_requests`).
- **Errors.** A run-time error stops the script on the chart bar that reads the
  request. The message names the requested timeframe and bar, and the error
  points at the code that failed. An illegal length names its input by the number that
  the script gives it (`an_illegal_length_in_a_request_names_the_input_of_the_script`).
  Where a program runs out of memory or of collection elements, the message has what
  the script left and the script's own limit
  (`an_error_about_a_limit_names_what_the_script_leaves_and_its_own_limit`). A request
  that is never read reports nothing.
- **Refused (`E0244`).** The message names what the expression uses or changes: a change
  to a collection, an object or a drawing of the script, a change that the program
  cannot run, confirmation flags, projected closing times, trading days or session flags,
  something that [a loop around the call](#requests-in-loops) changes, the end of a
  `for`, a `varip` variable, an object with a `varip` field, another request (except one of
  [`syminfo.cftc_code`](#the-cftc-code-of-a-symbol)), a drawing, `log.*`,
  `alert`, `math.random`, `strategy.*`, a value that the host supplies for the chart's
  bars alone (`bid`, `ask`, `dividends.future_*`, `earnings.future_*`,
  `chart.*_visible_bar_time`), or a result of another type.

A linked chart module asks its host for these values and gives the same ones. A script
that writes a requested `int / int` into text has no such module, as with a quotient of
the chart's own. A standalone module refuses the script. Its [signal slice](aot.md)
leaves out a request that only display code reads, unless the expression can raise a
`runtime.error` or its `calc_bars_count` matters beyond that code
([The count and the slice](#limiting-the-history-of-a-request)).

### Limiting the history of a request

`calc_bars_count` is the greatest number of recent historical bars that a request reads.
The expression runs from that many requested bars before the end of the history, as if the
earlier bars did not exist:

```pine
// The last 100 weeks, on every chart.
average = request.security(syminfo.tickerid, "1W", ta.sma(close, 20), calc_bars_count = 100)
```

- **What it counts.** Requested bars, and not chart bars: weeks for `"1W"`, the host's
  bars where it supplies `requestBars`, and single lower-timeframe bars for
  `request.security_lower_tf`. The last requested bar of the history is one of them, also
  while it is still in progress (*assumed*)
  (`a_count_limits_the_requested_bars_not_the_chart_bars`, `a_count_works_with_host_bars`,
  `an_intrabar_count_cuts_inside_a_row`).
- **Inside the request.** The first bar of the window is bar 0. History before it is `na`,
  indicators and `var` variables start there, and `barstate.isfirst`, `bar_index` and
  `last_bar_index` count from it (`the_first_bar_of_the_window_is_bar_zero`). A run-time
  error names the bar by this number. The values are those of a request without a count on a
  chart that starts with the window
  (`a_counted_request_equals_the_request_on_a_shortened_chart`).
- **On the chart.** Chart bars before the window read `na`, or an empty array for
  `request.security_lower_tf`. `gaps` and `lookahead` place the values as always. So with
  `lookahead_off` the first value appears when the first bar of the window closes, or on
  the last chart bar of the history if that requested bar is still in progress there
  (`every_gap_and_lookahead_mode_keeps_its_mapping`).
- **The count.** A `simple int`: a constant, an input with the choice of the host, or
  another value that is fixed for the run
  (`a_count_follows_inputs_and_simple_values`). A `series` value, a negative constant and
  `na` are `E0219`, and another type is `E0205` (`a_bad_count_is_refused`). A count that
  turns out to be negative or `na` in the run stops the script on the bar that reads the
  request (`a_negative_count_from_an_input_stops_the_run`). *Assumed:* where an
  `int / int` leaves a fraction, the whole part counts. 0 asks for all bars, as does a count
  above the number of bars (`zero_and_a_large_count_mean_all_bars`). The reference does not
  say what 0 means here. For `indicator()` and `strategy()` it means all bars.
- **The first call decides** (*assumed*). Calls that request the same expression on the same
  timeframe all use the count of the first one that runs. `gaps` and `lookahead` do not matter, nor
  do the names of variables, and `""` is the same timeframe as the chart's own written out
  (`the_first_call_decides_the_count`, `the_charts_timeframe_is_one_context`). A request
  in an argument of another one runs before it
  (`a_request_in_an_argument_decides_the_count`). A variable or a parameter that only
  passes on a price, an input or the whole expression makes no difference, so after
  `x = close` a request of `x` and one of `close` share the count
  (`a_value_in_a_variable_is_the_same_expression`). *Assumed:* two expressions are the
  same when they then compile to the same code with the same inputs. Another way to write
  a calculation is another expression, and so it can be when a variable keeps a part of
  it: after `y = close * 2`, `1 + y` and `1 + close * 2` are two. A tuple is one
  expression, so `[close, high]` and `close` are two. A call without a count, or with 0,
  has all bars and has no effect on the others
  (`other_expressions_and_timeframes_keep_their_own_count`). A request that runs first on
  a live bar is the first one only if the bar's last tick still reads it
  (`a_rolled_back_tick_decides_no_count`).
- **When the window starts.** The history at the start of the run fixes it. Live bars make
  the window longer and do not move its start
  (`live_windows_equal_a_session_on_a_shortened_chart`). So when the same bars are
  loaded again as history, the window starts later, and the values can differ. `maxBars`
  cuts the history first (`max_bars_cuts_before_the_count`). A strategy that runs a history
  bar once for each of its ticks has the same window on every bar
  (`replayed_history_ticks_do_not_move_the_window`).
- **It runs as a program.** A request with a count, or with an input or a calculation for it,
  [runs as a program](#requested-expressions-that-run-as-programs), also for a plain
  price. So it is refused where a program is: in the end of a `for`, and with an expression
  that a loop around the call changes. There the message names `calc_bars_count`
  (`a_counted_request_in_a_loop_follows_the_rule_for_programs`). On live bars it treats
  earlier live bars as a program does
  ([The state of its bar](#requested-expressions-that-run-as-programs)). A constant 0
  compiles as if the argument were not there.
- **The count and the slice.** A standalone module cannot run a request with a count. Its
  [signal slice](aot.md) leaves the request out if only display code reads it, the count is
  a constant, and every request of the same expression has the same count. Otherwise the
  request stays and the module is refused, because the count can be a bad one or decide
  what another request reads.
- **Clocks.** A requested bar before the window needs no trading day
  (`a_bar_before_the_window_needs_no_trading_day`). `time_close` still needs a clock that is
  known for the whole chart.
- **Other symbols.** The host has already placed their series on the chart's bars, so a
  count cannot apply to them. It is refused (`E0242`) for another symbol, for one that the
  run works out, and for a symbol or timeframe that is read each time the call runs
  (`a_count_for_another_symbol_is_refused`). `request.seed` accepts the argument and
  ignores it.

### Requests in loops

A [per-execution price](#prices-selected-on-each-execution) can read a different
symbol or timeframe on each pass. With fixed selectors, a requested expression
runs once for each requested bar, so every pass gets the same values. The expression can
hold what a loop itself cannot (`E0222`), such as `ta.ema`, and any other `ta.*` call: a request of
`ta.sma(close, 5)` in a loop is accepted and has the values that it
has outside of the loop (`a_loop_can_request_what_it_does_not_change`).

An expression that depends on something that the loop changes would need other values on
each pass. It is refused (`E0244`), wherever in the loop the change stands. Here the
message says that the expression uses `length`, which changes in the loop around the
call:

```pine
int length = 2
float total = 0
for i = 1 to 3
    total += request.security(syminfo.tickerid, "1D", ta.sma(close, length))
    length += 1
```

- **Where.** The rule holds in the body of a `for`, a `for...in` or a `while`, at any
  depth and also in the functions and libraries that the loop calls
  (`a_request_cannot_depend_on_what_a_loop_changes_after_it`,
  `a_request_in_a_library_cannot_depend_on_what_a_loop_changes`). It holds as well in the
  condition of a `while`, which is worked out before every pass. The start and the step of a
  `for` and the collection of a `for...in` are worked out once, ahead of the loop, so a
  request there is not in it. A library works its own variables out ahead of the script, so
  no loop of the script assigns to them. An array or an object in one follows the rule for
  collections below.
- **What a loop changes.** Its counter, each variable that it assigns to with `:=` or an
  operator such as `+=`, also to a field of its object, each collection and object that
  its code changes, and each `var` of a function that it calls. A variable that gets its
  value from one of these depends on it.
- **The names decide.** The compiler goes by the variables that the expression and the
  functions in it name, and by those that these got their values from. It does not follow
  their values from pass to pass. So it can refuse a request that has the same values on
  every pass, where that names
  - a variable that the loop assigns to, wherever that is declared, and also where it gets
    the same value each time. Examples are `length` in `nz(close) + 0 * length`, or in
    `ta.sma(close, twice)` after `twice = length * 2` above the loop, and a sum that an
    inner loop adds up above the call. Another variable of the same name that a block of
    the loop declares and changes counts too,
  - a `var` that the loop, or a function that it calls, declares, also one that never
    changes,
  - a collection or an object, where some variable may hold either it or one that the loop
    changes. Examples are a list that the loop itself makes and fills, an object of which
    only another field changes, and `a` after `c = up ? a : b`, where the loop changes `b`.

  Make the request ahead of the loop and use its result in the loop. A sum that a loop adds
  up can also go into a function that is requested: it then runs on the requested bars, with
  variables of its own (`what_a_loop_refuses_without_need_has_another_form`).
- **The end of a `for`.** It holds only requests that published versions accept there: those
  of a float or a bool that the [tree](#compound-sub-expressions) holds. Any other request is
  refused (`E0244`), written in the end or in a function that the end calls: one that runs as
  a program, one of an int, one of `syminfo.cftc_code`, one that stands in a second loop and holds a stateful
  call, such as a `ta.*` call or the history of a calculation
  (`the_end_of_a_for_holds_no_newer_request`), and one of a price with `gaps` or `lookahead`
  whose symbol the run works out. So is one with [a symbol or a timeframe that
  only the run knows](#symbols-and-timeframes-that-are-worked-out-in-the-run) (`E0242`),
  unless published versions accept that string. A function in the end is
  evaluated again at each check. A fixed request still has the same value on every
  pass. You can make that explicit by storing its result before the loop and using it in
  the end:

  ```pine
  float level = request.security(syminfo.tickerid, "60", math.max(close, open))
  int passes = 0
  for i = 0 to (level > close ? 2 : 1)
      passes += 1
  ```
- **Requests that keep the values from before the loop.** Some requests are accepted
  although they depend on something that the loop changes, because published versions
  accept them. On every pass they use its value from before the loop, and not the present
  one. In the body of a loop these are expressions that the
  [tree](#compound-sub-expressions) holds and that contain no `ta.*` call and no
  history of a calculation, such as `close * k`, `close[k]` or `src`, where `k` or `src` changes below
  the call. In the end of a `for` they are all that it holds, `ta.sma(close, length)` too.
  Requests for another symbol are no different
  (`older_requests_keep_the_values_from_before_the_loop`). A request of an int is not one of
  them, because published versions take it only where nothing needs it as an int
  (`a_loop_cannot_change_an_int_that_it_requests`). Neither is one with a symbol or a
  timeframe that published versions refuse, or one of a price with `gaps` or `lookahead`
  whose symbol the run works out (`a_loop_may_not_change_what_a_new_form_reads`).
- **The timeframe and the symbol of a fixed request.** In the body of a loop
  and in the end of a `for`, one that
  the loop changes below the call has its value from before the loop on every pass, whatever
  the expression is (`older_requests_keep_the_values_from_before_the_loop`). Only a request of
  [`syminfo.cftc_code`](#the-cftc-code-of-a-symbol) reads the present symbol. [Some that only
  the run knows](#symbols-and-timeframes-that-are-worked-out-in-the-run) are refused instead
  (`E0242`), and so is each in the condition of a `while`.

  The compiler warns (`W0016`) where a later pass could start with another value: the loop
  assigns to a variable that the string comes from, directly or through variables of the
  loop, operators, a choice or the parameter of a function that it calls
  (`a_loop_that_changes_a_fixed_string_after_the_request_is_warned_about`). It does not warn
  where constants and the order of the statements show that no pass starts with another
  value: the write cannot run, a `break` follows it, the bounds are constants that allow one
  pass, or the variable gets its first value back
  (`a_loop_that_leaves_a_fixed_string_alone_is_not_warned_about`). Other conditions are not
  worked out, so it can also warn about a write that never runs, or about a number that
  changes without changing the choice.

  ```pine
  string tf = "1W"
  float total = 0
  for i = 1 to 2
      total += nz(request.security(syminfo.tickerid, tf, close)) // W0016: weekly twice
      tf := "1D"
  ```

  To keep the first value, copy it to a variable before the loop and request the copy. To
  request several, write a request for each, or read a price in a loop over an array of
  them, such as `for tf in array.from("1W", "1D")`, which [reads the string each time the
  call runs](#prices-selected-on-each-execution)
  (`the_advice_about_a_changed_fixed_string_works`).
- **The merge settings of a fixed or a
  changing request.** `gaps` and `lookahead` are read before the run. One that
  the loop changes is refused (`E0206`), in the body, in the condition of a
  `while` and in the end of a `for`
  (`a_setting_that_changes_in_the_run_is_refused`,
  `a_loop_changes_a_setting_through_a_branch`,
  `the_end_of_a_for_does_not_keep_the_first_setting`).
- **The Pine manual.** It does not allow a requested expression that depends
  on the variables of a loop. It does not say what happens with a variable from
  outside the loop that the loop changes, or with a symbol or a timeframe that
  the loop changes below the call. The rules above for these cases are
  **assumed**.

## `request.*` external-data interfaces

The scalar `request.*` functions that source data external to the chart feed —
`request.dividends`, `request.splits`, `request.earnings`, `request.financial`,
`request.economic`, and `request.currency_rate` — are modeled as **interfaces**.
This network-free VM cannot fetch corporate actions, fundamentals, macro series,
or fx rates, so rather than omit them each accepts the canonical parameter
list, is typed as a `series float`, and lowers to the `READ_REQUEST` opcode.
The host-table boundary below is a deliberate subset, not
a claim that PineWASM implements each function's complete feed semantics.

**Selector folding.** The analyzer folds identifying arguments into a stable
key `member/arg0/arg1/…` (e.g. `financial/<TICKER>/<ITEM>/<PERIOD>`). The first
ticker/symbol argument of dividends, splits, earnings, and financial requests
may be `syminfo.ticker` or `syminfo.tickerid`, including unchanged aliases; the
VM resolves it against the chart's actual symbol for each run. Any other string that
the compiler does not know is [read each time the call
runs](#identifiers-read-on-each-execution). Positional and named arguments bind against each
function's parameter list in the coverage matrix, including maximum arity and scalar
types. The `currency` of dividends, earnings and financials [is a part of the
name](#currency-of-dividends-earnings-and-financials). Optional
merge/invalid-symbol/history-cap arguments are
type-checked but otherwise remain host concerns: this interface returns the
host value or `na` without fetching, merging, or converting data. So
`ignore_invalid_symbol = false` and `ignore_invalid_currency = false` do not
stop the run when the data is missing.

**Merge settings.** `gaps` and `lookahead` take [values of their own
types](language-support.md#merge-settings-of-requests) that are the same on every bar,
such as a constant or a choice by an input. They are checked but not applied. The host's
series is returned as supplied, so `barmerge.gaps_on` puts no `na` into it, and the name of
the series does not hold the setting (`data_requests_return_the_series_as_supplied`). A host
that wants gaps supplies them.

**Host-table backed.** At runtime the VM reads the per-bar value from the
optional table `MarketData::request_data: HashMap<String, Vec<f64>>`, keyed by
that selector. A **missing** key (the default — an empty map) makes the interface
return `na` every bar, so a script using `request.*` compiles and runs unchanged
without a data feed. A **present** series is read per bar (non-finite sample →
`na`; a series shorter than the bar count reads `na` past its end). Because the
table is a host input, a caller (or test) that _does_ have the data can supply it
and get real values back — the implemented interface is deterministic and
testable while data sourcing stays a host concern (matrix status: partial).

### Identifiers read on each execution

With dynamic requests enabled (the default), every `request.*()` parameter that
names the data takes a `series string`
([dynamic requests](https://www.tradingview.com/pine-script-docs/concepts/other-timeframes-and-data/#dynamic-requests)).
For the scalar functions these are the leading arguments: `symbol`, `financial_id` and
`period` of `request.financial`, `ticker` and `field` of `request.dividends`,
`request.earnings` and `request.splits`, `country_code` and `field` of
`request.economic`, `from` and `to` of `request.currency_rate`, and `source` and
`symbol` of `request.seed`.

```pine
//@version=6
indicator("Alternating companies")
x = bar_index % 2 == 0 ? "AAA" : "BBB"
plot(request.financial(x, "TOTAL_REVENUE", "FQ"))
```

**The name.** The call puts its strings together when it runs, and reads the current
bar of the series that the same constants name: `financial/AAA/TOTAL_REVENUE/FQ` and
`financial/BBB/TOTAL_REVENUE/FQ` here
(`each_function_looks_up_the_name_that_its_constants_give`). A call in a loop, a
function or a branch names the series of that pass or call, and one that does not
run names none. The arguments that name the data run once, in the order of the
parameters. A call whose identifiers the compiler knows keeps its fixed name and
the runtime version of its program. That includes the name of a constant, unless a
loop around the call assigns to it.

A loop that assigns to an alias of the chart's symbol, such as `s = syminfo.tickerid`
before it and `s := "AAA"` after the call in it, makes the next pass read the new symbol.
Earlier compilers read the chart's symbol on every pass. The compiler looks for
the assignment, not for what it assigns: a loop that gives the alias the same
symbol again has the same values as before, but its program also needs runtime ABI 10 or
later and runs in the interpreter alone. Pass `syminfo.tickerid` itself, or an alias that the loop
does not assign to, to keep the compiled routes.

**Slashes.** The strings go into the name as they are, with `/` between them, so
different identifiers can give the same name. `request.economic("A/B", "C")` and
`request.economic("A", "B/C")` both read `economic/A/B/C`. Constant identifiers have
always had this. An identifier that changes can hold any text, so a host should not
accept a name from [discovery](browser.md#supplying-named-series-on-demand) whose
identifiers have a slash: it has more parts than its function has identifiers.

**Empty and missing identifiers.** An empty string is a part of the name like any
other, and a string declared as `string s = na` is empty. `na` written as the identifier is `E0242`. One that is `na` in the run
names no data: the run stops at that bar with `Unsupported`, or the call gives `na` when
its `ignore_invalid_symbol` (`ignore_invalid_currency`) is true. A series that the
host did not supply is `na` in both cases, as for a constant name. The merge
settings are checked and [not applied](#request-external-data-interfaces). Two equal currencies give 1
and need no series.

**Discovery.** `RunResult::requested_data` lists the names that these calls put
together, in historical first-use order and each one once, with `supplied = false`
for a series that `request_data` does not have. Supply it under that name and [run
the program again](browser.md#supplying-named-series-on-demand). A call with a fixed
name is not listed, unless the name has a
[currency](#currency-of-dividends-earnings-and-financials). A run lists at most 4,096
names, and a name that a call puts together takes at most 64 KiB. More of either stops
the run with `Unsupported`. The memory limit of the run counts each name, and is the only
limit on the length of a fixed one.

**Realtime.** A live bar can read any name that a scalar request read on a historical
bar, whether a call put it together or has fixed identifiers
(`a_live_bar_reads_what_a_fixed_call_read_in_history`). A fixed call in a branch that
did not run in history does not count. Any other name stops the run with `Unsupported`,
and the message has the name. A script must
[request all of its data on historical
bars](https://www.tradingview.com/pine-script-docs/concepts/other-timeframes-and-data/#dynamic-requests).

**Without dynamic requests.** `dynamic_requests = false` makes a `series string`
`E0242`. A string that is fixed for the run, such as an `input.symbol()`, is accepted.

These programs need runtime ABI 10 or later and the interpreter. The compiled routes refuse
them with the name of the function. Three points are assumptions, because the manual
does not settle them: that a missing identifier counts as an invalid symbol, that the
strings are compared as they are (`"usd"` and `"USD"` are two currencies), and that a
live bar may use a name that only another call has read. A read of
`request.security` does not count as one.

### Currency of dividends, earnings and financials

`request.dividends`, `request.earnings` and `request.financial` take a `currency`, a
`series string` that says in which currency the script wants the values
([currency](https://www.tradingview.com/pine-script-docs/concepts/other-timeframes-and-data/#currency)).
PineWASM does not convert anything. It asks the host for a series of its own:

```pine
//@version=6
indicator("Revenue in euros")
plot(request.financial("NASDAQ:AAPL", "TOTAL_REVENUE", "FQ", currency = currency.EUR))
```

reads `currency/EUR/financial/NASDAQ:AAPL/TOTAL_REVENUE/FQ`
(`a_currency_reads_its_own_series`). When the host did not supply that series, the call
gives `na`. It never gives the series without a currency instead, and it uses no
`currency_rate/...` series, so a value in another currency cannot pass for the one that
the script asked for (`a_missing_currency_is_na_and_never_another_series`). Earlier
compilers ignored the argument.

**Which name.** The plain name is the one that the call has without the argument, such
as `financial/NASDAQ:AAPL/TOTAL_REVENUE/FQ`.

| Currency | Symbol | Name |
| --- | --- | --- |
| none, or `currency.NONE` | any | the plain name |
| the chart's `syminfo.currency`, as itself or as its text | the chart's own | the plain name |
| any other case | any | `currency/<CODE>/<plain name>` |

The chart's own symbol is `syminfo.tickerid`, `syminfo.ticker`, their texts,
`syminfo.prefix + ":" + syminfo.ticker` and `""`. The same symbol in another spelling, or
with modifiers, counts as another symbol. Each run decides it again, so one program
serves charts in different currencies.

**What the host answers.** The amounts in a plain series must be in the currency of the
symbol's prices. For the chart's symbol that is `syminfo.currency`, not the currency in
which the company reports. A request for the chart's own currency reads this plain
series, and PineWASM cannot see a wrong unit in it. PineWASM also does not know which
metrics are amounts of money. A currency on a number of employees or on a ratio asks for a
`currency/...` name as well, and the host decides what it answers.

**Valid currencies.** A currency is one of the codes of `currency.*`, as the constant or
as its text, or any other text of three capital letters, such as `"DOP"`
(`a_code_outside_the_constants_reads_its_own_series`). The text counts exactly as written:
`"usd"` and `""` are none. A constant that is not a code is `E0219`. `na` written as the
currency is `E0242`. A currency that is known only in the run and is `na` or no code stops
the run at that call with `Unsupported`, also when `ignore_invalid_symbol` is true, which is about the symbol
(`a_computed_currency_that_is_no_code_stops_the_run`). A string declared as
`string c = na` is empty, and so it is no code. The chart's own `syminfo.currency`
is valid even if it is not written like a code, such as `"GBp"`. For another symbol it must
not be empty or have a slash. Written as a constant, such a text is still `E0219`,
because the compiler does not know the chart. Pass `syminfo.currency` instead
(`an_unlisted_currency_of_the_chart_is_accepted`).

**The host must supply `syminfo.currency`.** It is `""` by default. Then
`currency = currency.USD` on the chart's symbol cannot be seen as the chart's own currency
and reads `currency/USD/...`, and `currency = syminfo.currency` on another symbol stops
the run.

**The omitted argument.** The reference gives `syminfo.currency` as the default. A
call without the argument reads the plain name for every symbol, and the host answers in
that symbol's own currency. A call with `currency = syminfo.currency` on another symbol
asks for the chart's currency. PineWASM keeps the two apart because it does not know the
currency of another symbol, and a script that names no currency must not lose its data.

**Discovery.** `RunResult::requested_data` lists every name with a currency that a
historical bar reads, also when all arguments are constants
(`names_are_listed_once_and_in_order`). A plain name is listed when the call puts it
together in the run: when an [identifier](#identifiers-read-on-each-execution) or the
currency is known only then, or when a call with a constant currency or
`syminfo.currency` has a written symbol and a slash in one of its identifiers.

**Realtime.** A call whose identifiers are fixed can run for the first time on a live
bar. It reads a series that the host supplied. A `currency/...` series that the host did
not supply stops the run with `Unsupported`, because a live bar cannot list it
(`a_live_bar_reads_supplied_data_and_stops_without_it`). A missing plain series is `na`, as
without the argument (`a_live_bar_reads_a_missing_plain_series_as_na`). So is a missing
`currency/...` series that a historical bar asked for, because it is in the list. A call
with an identifier that is known only in the run keeps the [rule for
those](#identifiers-read-on-each-execution).

**Without dynamic requests.** A currency that can change from bar to bar is `E0242`. One
that is fixed for the run, such as an `input.string()`, is accepted.

A constant currency and `syminfo.currency` work on the compiled chart routes when the
identifiers are fixed too. Those routes report no `requested_data`. A currency from an
input or a calculation needs the interpreter, and so does a currency on a written symbol
when the symbol or another identifier has a slash. Every program that names a currency
needs runtime ABI 10, except where the argument changes nothing: `currency.NONE`, and
`syminfo.currency` on `syminfo.tickerid` or `syminfo.ticker`.

These points are *assumed*: that any three capital letters are a currency and that an
unknown one reads `na`, that codes are compared as they are, that a wrong currency
stops the run whatever `ignore_invalid_symbol` says, the meaning of the omitted argument
for another symbol, the spellings that count as the chart's symbol, and that
`dynamic_requests = false` applies to the currency.

### `request.seed` and `request.security_lower_tf`

**`request.seed` (MISC).** `request.seed(source, symbol, expression,
ignore_invalid_symbol?, calc_bars_count?)` is a scalar
host-or-default interface reusing the `READ_REQUEST` path: the `source`/`symbol`
strings form a `seed/…` selector read from `request_data`
(host-or-default `na`); the required numeric `expression` and optional trailing
parameters are type-checked, but the value comes from the host table (no
second-`CsilFunction` execution — data sourcing is a host concern).

**`request.security_lower_tf` (MISC).** `request.security_lower_tf(symbol,
timeframe, expression, ignore_invalid_symbol?, currency?,
ignore_invalid_timeframe?, calc_bars_count?)` accepts all seven arguments by
position or name. The symbol must be [the chart's
own](#the-symbol-of-a-lower-timeframe-request) and the timeframe must
have a fixed host key (`E0246`). The expression is a price, or a
[calculation on the lower-timeframe bars](#expressions-on-lower-timeframe-bars).
The host supplies the values of each price in its own entry,
`security_lower_tf/syminfo.tickerid/<timeframe>/<Price>`. The remaining host controls
(`ignore_invalid_symbol` and `currency`) are type-checked and leave the supplied rows
unchanged. `calc_bars_count` [limits](#limiting-the-history-of-a-request) how many of the
last lower-timeframe bars the call sees. A price then runs as a program too
(`READ_LOWER_TF_PROGRAM`), with the rules below. A tuple of prices has one window for all
of them, so with a count their rows must have the same length, and one missing entry
leaves every array empty.

The compiler checks literal timeframe syntax (`E0219`) and emits a guard
before the read. A blank interval means the chart interval.
The guard compares durations using `timeframe.in_seconds` and evaluates
`ignore_invalid_timeframe` once per executed call, including tuple requests.
A higher interval stops execution unless the flag is true on that bar.
In that case each result is an `na` array handle and the host table is
never read. Test `na(xs)` before using array methods on a suppressed result.
Recompile older programs to get this guard.

The selector uses a fixed string or a string input's default value. A
changed input that selects a higher interval follows the same rule above.
A changed input that selects an eligible interval stops with an explicit
error because the instruction cannot select a different host key at run time.
A constant timeframe that a loop around the call changes is refused (`E0246`,
`a_loop_cannot_change_the_timeframe`).

For an equal or lower interval, the VM reads the optional table
`MarketData::security_lower_tf_data: HashMap<String, Vec<Vec<f64>>>`. An entry has one
row for each chart bar, with the values of one price on the lower-timeframe bars in it,
earliest first. For a price on its own (`READ_SECURITY_LOWER_TF`), the VM builds a new
`array<float>` of the row of the current bar. A **missing** key or an uncovered bar (the
default) yields an **empty** array, and a non-finite value `na`. This VM only aggregates
_up_, so lower-timeframe intrabar decomposition stays a host concern (matrix note).

### The symbol of a lower-timeframe request

`request.security_lower_tf` reads the lower-timeframe bars of the chart's own symbol. The
symbol can be any string: a literal, an input that the app can set, a variable, a
parameter of a function, or a value that changes between bars or passes of a loop.

```pine
symbol = input.symbol("")
closes = request.security_lower_tf(symbol, "5", close)
```

- **The chart's names.** They are `""`, `syminfo.tickerid`, `syminfo.ticker` and
  `syminfo.prefix + ":" + syminfo.ticker`, compared exactly, as for
  [`request.security`](#symbols-and-timeframes-that-are-worked-out-in-the-run)
  (`every_name_of_the_chart_reads_its_rows`). All of them read the same entries, those of
  `syminfo.tickerid` (`the_compiled_entry_is_always_that_of_tickerid`). Older versions read
  other entries for `syminfo.ticker`.
- **Another symbol that the compiler knows** is refused (`E0246`). That includes a name
  that the script writes out, also when it is the chart's own: write `syminfo.tickerid` or
  `""` instead. A direct call of `ticker.heikinashi`, `ticker.renko`, `ticker.linebreak`,
  `ticker.kagi` or `ticker.pointfigure` is another symbol too
  (`another_constant_symbol_is_refused_when_the_script_is_compiled`).
- **Another symbol that only the run knows** stops the script at the call, with a message
  that names it, by its first 100 characters if it is longer
  (`the_message_shows_the_start_of_a_long_symbol`). The result is never the chart's data
  and never an empty array
  (`the_app_can_set_the_symbol_of_an_input`, `a_symbol_can_change_between_bars`,
  `a_loop_that_changes_the_symbol_is_checked_on_each_pass`). A call that does not run does
  not check its symbol (`a_skipped_call_does_not_check_its_symbol`). A
  constructed ID without other settings is the plain name of its symbol, so
  `ticker.new(syminfo.prefix, syminfo.ticker)` and `ticker.standard(syminfo.tickerid)` are
  the chart. One with a session or another setting is not, so such a call stops
  (`only_a_built_ticker_that_is_the_charts_name_gives_its_rows`).
- **Kept variables.** A `var` or `varip` that a statement writes can hold another symbol on
  a later bar, so the run checks it on each bar
  (`a_symbol_that_a_variable_keeps_is_checked_on_each_bar`,
  `a_variable_can_start_as_another_symbol`). One that nothing writes keeps its first value.
- **A missing symbol.** *Assumed:* a symbol that is `na` in the run stops the script at the
  call. A string declared as `string s = na` is empty, and so it is the chart
  (`a_missing_symbol_stops_the_run`). `request.security` takes a fixed `na` as the
  chart's symbol.
- **The other arguments.** The symbol is worked out once for each call that runs, before
  the arguments after it (`the_symbol_is_worked_out_once_and_in_order`). *Assumed:* it is
  checked before the timeframe, and neither `ignore_invalid_symbol` nor
  `ignore_invalid_timeframe` turns the check off
  (`the_ignore_flags_do_not_hide_another_symbol`).
- **Fixed symbols.** With `dynamic_requests = false` the symbol must be known to stay the
  same (`a_script_without_dynamic_requests_needs_a_fixed_symbol`). One that can change is
  refused (`E0242`, or `E0252` for a `var` in a function), and so is a `series string` that
  is not set to just an input, `syminfo.tickerid` or `syminfo.ticker`. A `var` that nothing
  writes stays the same (`a_variable_that_nothing_writes_is_fixed`).

### Expressions on lower-timeframe bars

Any other expression of `request.security_lower_tf` becomes a program of its own
(`READ_LOWER_TF_PROGRAM`), like the
[requested expressions that run as programs](#requested-expressions-that-run-as-programs):

```pine
moves = request.security_lower_tf(syminfo.tickerid, "5", ta.change(close) / (high - low))
[averages, up] = request.security_lower_tf(syminfo.tickerid, "5", [ta.sma(close, 3), close > open])
```

It takes what a program of `request.security` takes: calculations, conditions, history,
inputs, `ta.*` functions, functions with statements, and tuples. The rules there on the
code before the call, on what the code may change, on lengths, on loops and on the size
of the code hold here too. The differences are these.

- **The bars.** The rows of all chart bars, one after the other, are the bars of one
  calculation. With a `calc_bars_count` they are the [last ones
  only](#limiting-the-history-of-a-request), and the first of those is bar 0. So `close[1]`
  on the first bar in a chart bar is the last bar before it, also across chart bars without
  rows. `ta.*` functions and `var` variables keep their state from one chart bar to the
  next, and without a count `bar_index` is 0 at the first supplied value. The values are the
  ones that the same code plots on a chart of these bars
  (`every_expression_has_the_values_of_the_lower_chart`,
  `every_indicator_has_the_values_of_the_lower_chart`, `hand_calculated_rows`). A call in a
  branch that skips chart bars still sees every one of these rows
  (`a_call_that_skips_bars_sees_every_row`).
- **The result.** An array with one element for each lower-timeframe bar in the chart
  bar, or one array for each value of a tuple. The elements are floats, ints or bools.
  An `array<int>` holds the whole part of an uneven `int / int`, like every int array,
  where `request.security` keeps the fraction. So a ratio of two ints can come back as
  zeros. The compiler warns (`W0012`) where a requested int can have a fraction: request
  `float(x)`, or divide by a float, to keep it, or `int(x)` if you want the whole part
  (`a_dropped_fraction_is_a_warning`). An int of 2^53 or more
  stops the script on the chart bar that reads it (`results_keep_their_type`). Each read
  gives a new array
  (`each_call_keeps_its_own_state_and_gives_a_new_array`).
- **The entries it reads.** A price reads its own entry. `hl2` reads `.../Hl2` and is
  not worked out from `high` and `low` (`a_price_reads_its_own_entry`). An
  `input.source` reads the entry of the chosen price. An indicator that takes the bar
  itself needs the entries of what it takes: `High`, `Low` and `Close` for the true range
  (`ta.atr`, `ta.tr`, `ta.supertrend`, `ta.dmi`), for example. The
  [table for hosts](browser.md#lower-timeframe-values) lists them. *Assumed:* an
  expression that reads no price, such as `bar_index`, has as many bars as the `Close`
  entry (`an_indicator_needs_only_the_entries_that_it_reads`).
- **Missing and uneven rows.** Without one of the entries every array is empty, and the
  program does not run (`a_missing_entry_gives_empty_arrays`). The rows of all entries
  that one expression reads must have the same length on each chart bar of the run. If
  they do not, the script stops with `MalformedMarketData`, and the message names two
  entries, their lengths and the chart bar (`unequal_rows_name_both_entries`). An entry
  that ends early has 0 values on the later bars. A tuple is one expression: if one of
  its values is not a plain price, or if the call has a `calc_bars_count`, all of them come
  from one program, and their arrays have the same size. Any other tuple of plain prices,
  also one that a function returns, reads each entry as it is. All rows are checked, also
  those before the window of a `calc_bars_count`.
- **What it knows about its bar.** The prices, the volume, `bar_index`,
  `last_bar_index`, `timeframe.*` and `barstate.isfirst`, `islast`, `isnew`,
  `ishistory` and `isrealtime`. `timeframe.*` describes the requested timeframe, and
  `timeframe.main_period` stays the chart's
  (`the_expression_describes_the_lower_timeframe`). The host supplies no times for these
  bars. So the script is refused (`E0246`) if the expression needs one: `time`,
  `time_close`, `time_tradingday`, `timenow`, `last_bar_time`, the calendar fields such
  as `hour`, `session.*`, `time(...)`, `time_close(...)`, `timeframe.change(...)`,
  `ta.vwap` without an anchor (the variable too), `barstate.isconfirmed` and `barstate.islastconfirmedhistory`
  (`a_refusal_names_what_needs_the_time_of_a_bar`). `hour(t)`, `timestamp(...)` and
  `str.format_time(t, ...)` with a time of the script are accepted. Everything else that a
  program of `request.security` cannot hold is `E0246` here
  (`a_refusal_names_what_the_expression_uses`).
- **Loops.** Published versions of `request.security` take some calculations that a loop
  changes, and some in the end of a `for`, and keep them. No published version took these
  expressions, so here a calculation that uses what the loop changes is always refused,
  and the end of a `for` holds only a plain price without a `calc_bars_count` (`E0246`,
  `a_loop_cannot_request_what_it_changes`).
- **Code around a plain price.** A function that returns a plain price runs on the chart,
  with every change that it makes. With a calculation in its place, the function runs in
  the program, which cannot change an object of the script.
- **Live bars.** A session reads the rows of a live chart bar from the table that it
  started with. Rows of a live chart bar are realtime bars. Each one is the last bar when
  it runs, and it is new. When a tick runs a chart bar again with the same row, the values
  are used again. If its row is another one, or if the bar has become live, all rows run
  again, which gives the values of a calculation that goes on from the state before that
  chart bar (`a_live_session_matches_a_fresh_run`,
  `new_rows_start_from_the_state_before_the_chart_bar`). A strategy that runs a history bar
  once for each of its ticks sees the whole row each time, and the program runs once
  (`a_replay_of_the_history_runs_the_rows_once`).
- **The limits.** The program runs over all rows when the call is first read, and that
  counts on this chart bar. Each row costs what the program runs on it. Finding the
  rows costs one unit for each chart bar and entry, copying them one for each value, and
  each read one for each element. The bars, the engine and the values take their memory
  from `max_vm_bytes_per_run` before they are built
  (`rows_spend_the_limits_of_the_script`). A long history of short bars, or a loop in the
  expression, can need a higher `max_instructions_per_bar`. The message then names
  `request.security_lower_tf`.

A linked chart module asks its host for these arrays and gives the same ones. A
standalone module refuses the script by the name `request.security_lower_tf`.

The names and signatures are listed in the coverage matrix; host-dependent
behavior and edge cases remain matrix-noted assumptions.

## Order-flow footprint interface

`request.footprint()` and the `footprint.*`/`volume_row.*` accessors follow the
same host-or-default pattern over **object types**. A `footprint` carries
four aggregates (`buy_volume`, `sell_volume`, `total_volume`, `delta`), three
`volume_row` references (`poc`, `vah`, `val`) and a `rows` array. Each
`volume_row` carries six scalars (`buy_volume`, `sell_volume`, `total_volume`,
`delta`, `up_price`, `down_price`) and two imbalance predicates
(`has_buy_imbalance`, `has_sell_imbalance`).

**Object model.** `request.footprint(...)` lowers to the `BUILD_FOOTPRINT_ROWS`
opcode, or to `BUILD_FOOTPRINT_REQUEST` when it names a row size. The analyzer folds the call's leading constant-string arguments into a
selector (`footprint/…`, mirroring `request.*`) when the call starts with a
string (see **Arguments** below). At runtime the VM materializes the object
from the optional host table — allocating a `volume_row` heap object per host
row, the `rows` array, then the `footprint` object — and pushes its handle. Each
`footprint.*`/`volume_row.*` accessor is a plain field read (`GET_FIELD`) over
that object, so an **`na` receiver is a structured `NaFieldAccess` runtime
error** (never a panic). Drawing objects differ: on an `na` drawing id, getters
return `na` and setters do nothing.
`footprint.get_row_by_price(fp, price)` (the `FOOTPRINT_ROW_BY_PRICE` opcode)
scans the footprint's rows and returns the first `volume_row` whose
`[down_price, up_price]` range contains `price`, or `na`.

Every accessor can be called as a function or as a method of its object:
`fp.poc().up_price()` is `volume_row.up_price(footprint.poc(fp))`, and
`fp.get_row_by_price(price)` leaves out only the `id`. Both forms give the same
values and runtime errors. A method that the script declares for the type wins over
the built-in one when it can take the arguments.

**Host-table backed.** The VM reads the per-bar sample from the optional table
`MarketData::footprint_data: HashMap<String, Vec<Option<HostFootprint>>>`, keyed
by the selector. A **missing** key or a `null`/absent bar entry (the default)
makes `request.footprint()` build an object with missing aggregates and
levels and an empty array. Hosts still provide numeric level prices in
`HostFootprint`. The VM chooses rows once when it builds the object, charging
one extra instruction per host row. Clearing or reordering the returned
array leaves the selected references intact.

A finite level price must fall inside a row's inclusive, finite bounds.
If several rows qualify, POC prefers the greatest finite total volume,
VAH prefers a matching upper edge and VAL prefers a matching lower edge.
Host order breaks ties. An unmatched level returns `na`. Guard it with
`na()` before reading a field. For example, use
`na(p) ? na : p.up_price()` with `p = fp.poc()`.
Cached programs using `BUILD_FOOTPRINT` keep their numeric fields.

No real order-flow feed is involved — data sourcing stays a host concern. The
names and signatures are listed in the coverage matrix; host-dependent
behavior and unspecified edge cases remain matrix-noted assumptions.

**Arguments.** The signature is the one of the
[Pine manual](https://www.tradingview.com/pine-script-docs/concepts/other-timeframes-and-data/#requestfootprint):
`request.footprint(ticks_per_row, va_percent, imbalance_percent)`.

| Parameter | Type | Default | Accepted values |
|---|---|---|---|
| `ticks_per_row` | `simple int` | none, required | 1 or more |
| `va_percent` | `simple float` | 70 | 0 to 100 |
| `imbalance_percent` | `simple float` | 300 | 0 or more |

Arguments may be positional or named. An `int` is accepted where a `float` is
expected. A `series` argument is `E0206`. A number the compiler can work out that
is outside the accepted values is `E0248`, and so is the literal `na`. Any other
value outside them, such as an input or a constant that holds `na`, is a runtime
error on the bar where the call runs. The manual gives the range of
`ticks_per_row` only. The other two ranges are PineWASM's reading of what the
manual says the percentages mean, and so is the refusal of `na`.

The three values choose the entry of the host table. For
`request.footprint(100, imbalance_percent = 250)` the key is:

```text
footprint:ticks_per_row=100,va_percent=70,imbalance_percent=250
```

A key always names all three values, defaults included. A percentage is written
as its shortest exact decimal, without an exponent (`70`, `68.5`). A host can
read the arguments of a call from its key, or build the key from the input
values it passes to the run. If the table has no such key, the call reads the
entry `footprint`. A host that has one set of footprints can supply it there, but
it then answers every combination of arguments. The compiler does not count
these calls: the manual allows one footprint request in a script, and PineWASM
accepts more.

**The form that starts with a string.** A call without arguments, or whose first
argument is positional and a string, is PineWASM's own host form. Its leading
string literals make the key: `request.footprint()` reads `footprint` and
`request.footprint("XYZ")` reads `footprint/XYZ`. The other arguments are ignored
and cannot be named. The two forms share the entry `footprint` and no other key.
The documented form lowers to the `BUILD_FOOTPRINT_REQUEST` opcode, which works out
its key in the run and builds the same object, with the same level rows and the
same charge per host row.

### Market-entry funding

Market entries apply two funding checks before changing positions. Admission
compares the fill-price requirement with the last execution mark's equity,
rounded to the same four decimals used for percent sizing. If admission fails,
a reversal leaves the old position intact. The opening leg then checks exact
funds at that execution mark. This can admit a closing transaction while
discarding an opening leg at a rounding boundary. Conversely, an admitted
price gap can open exposure that immediately requires margin liquidation.
Explicit reductions and price-based orders retain their existing fill rules.

Synthetic VM regressions cover whole-contract gap rejection, fractional
percent-sizing boundaries, atomic entry versus order reductions, and immediate
liquidation after an admitted reversal. These synthetic tests check the behavior
described above.


### Boolean history normalization

Unavailable boolean history reads expose `false`, although the internal storage
uses a missing sentinel. Shared typed lowering applies boolean conversion after
static or dynamic reads, including compound-expression history. Evidence:
`unavailable_boolean_history_returns_false_in_v6` (VM) and
`unavailable_boolean_history_matches_compiled_wasm` (compiled Wasm), covering
user variables, built-ins, and compound expressions on the first three bars.

### Bools without data

Every other bool result without data is `false` too, since
[a bool is never `na`](https://www.tradingview.com/pine-script-docs/language/type-system/#bool).
The code that produces the value makes it `false`:

- `ta.valuewhen` of a bool before enough occurrences exist;
- `map.get` and `map.remove` of a missing key and `map.put` of a new one, in a
  map with bool values;
- the cells of a line that `matrix.add_row` or `matrix.add_col` adds to a bool
  matrix without an array. They are stored as `false`;
- `array.get` with an `na` index on a bool array;
- `str.contains`, `str.startswith` and `str.endswith` with an `na` string. A
  string that is declared with `na` is empty text, not an `na` string;
- `request.security` of a bool before the first requested value and on a gap bar
  of `barmerge.gaps_on`, on history and on live ticks. This includes each bool of
  a tuple. A number beside it stays `na`.

The reference says `na` in general for a missing map key, a matrix line without
an array and a gap. `false` for a bool there follows from the rule for bools.
Evidence: `crates/pinewasm_compiler/tests/missing_bools.rs`,
`a_requested_bool_without_a_value_is_false_on_a_tick`
(`crates/pinewasm_compiler/tests/request_live_ticks.rs`) and
`native_bools_without_data_are_false` (`crates/pinewasm_aot/tests/differential.rs`).


The current language regression indicator includes fractional-alpha colors and
therefore uses the VM fallback on ABI v6, whose native color payload stores
whole transparency percentages. Emitter inventory and tier snapshots record
that boundary explicitly. The split-handoff suite tests a named whole-alpha
variant to retain large-script native handoff coverage; it does not certify the
fractional-alpha regression indicator as native.
