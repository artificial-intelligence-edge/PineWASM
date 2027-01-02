import { readFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { dirname, join } from 'node:path';
import init, {
  AotHost,
  IncrementalSession,
  PreparedProgram,
  PreparedDataset,
  compile,
  compileStandaloneWasmProgram,
  compileAndRun,
  compileProgramToWasm,
  runProgram,
  searchFiles,
  version,
} from '@aiedge/pinewasm';

const require = createRequire(import.meta.url);
const packageRoot = dirname(require.resolve('@aiedge/pinewasm/package.json'));
const render = (value) => JSON.stringify(
  value,
  (_key, item) => typeof item === 'bigint' ? `${item}n` : item,
);
const assert = (condition, message, value) => {
  if (!condition) {
    throw new Error(`${message}${value === undefined ? '' : `: ${render(value)}`}`);
  }
};
const pine = (sourceText) => sourceText.replace(/^ {10}/gm, '').trimStart();
const expectThrow = (label, expected, call) => {
  try {
    call();
  } catch (error) {
    assert(String(error).includes(expected), `${label} threw the wrong error`, String(error));
    return;
  }
  throw new Error(`${label} did not throw`);
};

const packReport = JSON.parse(await readFile(
  `${process.env.RUNNER_TEMP}/pinewasm-npm-pack.json`,
  'utf8',
));
const packageManifest = JSON.parse(await readFile(
  join(packageRoot, 'package.json'),
  'utf8',
));
const expectedPackageFiles = [
  'LICENSE',
  'NOTICE',
  'README.md',
  'THIRD_PARTY_LICENSES.txt',
  'package.json',
  'pinewasm.d.ts',
  'pinewasm.js',
  'pinewasm_bg.wasm',
];
const packageSummary = Array.isArray(packReport)
  ? packReport[0]
  : Object.values(packReport)[0];
const packageFiles = packageSummary?.files
  ?.map(({ path }) => path)
  .sort();
if (
  packageSummary?.name !== '@aiedge/pinewasm' ||
  packageSummary?.entryCount !== expectedPackageFiles.length ||
  JSON.stringify(packageFiles) !== JSON.stringify(expectedPackageFiles) ||
  packageManifest.name !== '@aiedge/pinewasm' ||
  packageManifest.publishConfig?.access !== 'public'
) {
  throw new Error(`unexpected npm package surface: ${JSON.stringify({
    packageSummary,
    packageManifest,
  })}`);
}

const bytes = await readFile(
  require.resolve('@aiedge/pinewasm/pinewasm_bg.wasm'),
);
await init({ module_or_path: bytes });
const identity = version();
const source = '//@version=6\nindicator("CI smoke")\nplot(close)\n';
const result = compile(source, { emitIl: true });
const aliasResult = compile(source, { emitCsil: true });
expectThrow('duplicate compile option aliases', 'invalid compile options', () => {
  compile(source, { emitIl: true, emitCsil: true });
});
expectThrow('present undefined compile option', 'invalid compile options', () => {
  compile(source, { emitIl: undefined });
});
const exampleSource = '//@version=6\nindicator("Example")\nx = close - close[1]\nplot(x)\n';
const close = [10, 12, 11];
const runResult = compileAndRun(exampleSource, {
  open: close,
  high: close,
  low: close,
  close,
  volume: [1, 1, 1],
});
if (
  !identity || identity.ilVersion !== 2 || identity.languageVersion !== 6 ||
  identity.sourceRevision !== process.env.GITHUB_SHA
) {
  throw new Error(`unexpected version surface: ${JSON.stringify(identity)}`);
}
if (
  !result || result.success !== true || !result.program || !result.ilText ||
  result.csilText !== undefined || !result.timings ||
  result.timings.ilMs === undefined || result.timings.csilMs !== undefined
) {
  throw new Error('PineWASM package compile smoke failed');
}
assert(
  Object.hasOwn(result, 'astDebug') && result.astDebug === null,
  'non-skipped Option::None must remain an explicit null',
  result,
);
if (!aliasResult || aliasResult.success !== true || !aliasResult.ilText) {
  throw new Error('PineWASM expanded CSIL option alias failed');
}
if (
  runResult.diagnostics.length !== 0 || runResult.runtimeErrors.length !== 0 ||
  runResult.barsExecuted !== 3 ||
  JSON.stringify(runResult.plots?.[0]?.values) !== JSON.stringify([null, 2, -1])
) {
  throw new Error(`PineWASM README smoke failed: ${JSON.stringify(runResult)}`);
}
assert(
  !Object.hasOwn(runResult, 'strategy') &&
  !Object.hasOwn(runResult, 'drawings') &&
  !Object.hasOwn(runResult, 'realtimeTrace'),
  'empty optional RunResult fields must stay omitted',
  runResult,
);

const oneBar = {
  open: [11],
  high: [12],
  low: [10],
  close: [11.5],
  volume: [100],
  time: [1_700_000_000_000n],
};
const inputSource = pine(`//@version=6
indicator("Typed inputs")
enum Mode
    fast
    slow
integer = input.int(1)
decimal = input.float(1.0)
enabled = input.bool(false)
textValue = input.string("default")
shade = input.color(#000000)
price = input.source(close)
mode = input.enum(Mode.fast)
plot(integer)
plot(decimal)
plot(enabled ? 1.0 : 0.0)
plot(textValue == "override" ? 1.0 : 0.0)
plot(price)
plot(mode == Mode.slow ? 1.0 : 0.0)
plot(close, color=shade)
`);
const inputCompile = compile(inputSource);
assert(inputCompile.success && inputCompile.program, 'typed input fixture did not compile', inputCompile);
const inputProgram = inputCompile.program;
expectThrow('present undefined run option', 'invalid run options', () => {
  runProgram(inputProgram, oneBar, { realtimeTrace: undefined });
});
// A present `undefined` acts as `null` where the declared type accepts `null`,
// and is refused everywhere else.
for (const option of ['maxBars', 'realtime', 'randomSeed']) {
  const absent = runProgram(inputProgram, oneBar, {});
  const present = runProgram(inputProgram, oneBar, { [option]: undefined });
  assert(
    present.runtimeErrors.length === 0 && render(present.plots) === render(absent.plots),
    `undefined ${option} did not act as null`,
    present,
  );
}
for (const option of [
  'maxInstructionsPerBar', 'maxInstructionsPerRun', 'maxStringBytesPerRun', 'maxVmBytesPerRun',
  'maxStackDepth', 'maxCollectionElements', 'profile', 'inputs', 'externalSources', 'strategy',
]) {
  expectThrow(`undefined ${option}`, 'invalid run options', () => {
    runProgram(inputProgram, oneBar, { [option]: undefined });
  });
}
assert(
  typeof inputProgram.inputs[0]?.defval?.Int === 'bigint',
  'compiled integer metadata did not preserve its exact wire type',
  inputProgram.inputs[0],
);
const inputRun = runProgram(inputProgram, oneBar, {
  maxInstructionsPerRun: 1_000_000n,
  maxStackDepth: 1_024n,
  maxBars: 1n,
  maxCollectionElements: 100_000n,
  inputs: new Map([
    [0, { Int: 7 }],
    [1, { Float: 2.5 }],
    [2, { Bool: true }],
    [3, { String: 'override' }],
    [4, { Color: { r: 33, g: 150, b: 243, t: 0 } }],
    [5, { Source: 'Open' }],
    [6, { Enum: { name: 'Mode', index: 1, member: 'slow' } }],
  ]),
});
assert(inputRun.runtimeErrors.length === 0, 'typed inputs produced runtime errors', inputRun);
const inputValues = inputRun.plots.map((plot) => plot.values[0]);
assert(
  inputValues[0] === 7 && inputValues[1] === 2.5 &&
  inputValues[2] === 1 && inputValues[3] === 1 &&
  inputValues[4] === 11 && inputValues[5] === 1,
  'tagged input values did not reach the VM',
  inputValues,
);
assert(
  inputRun.plots[6]?.colors?.[0]?.values?.[0] === '#2196F3',
  'tagged color input did not reach the plot color lane',
  inputRun.plots[6],
);
const exactIntegerCompile = compile(pine(`//@version=6
indicator("Exact integer override")
integer = input.int(0)
plot(integer == 9007199254740993 ? 1.0 : 0.0)
`));
assert(
  exactIntegerCompile.success && exactIntegerCompile.program,
  'exact integer fixture did not compile',
  exactIntegerCompile,
);
for (const integer of [9_007_199_254_740_993n, '9007199254740993']) {
  const integerRun = runProgram(exactIntegerCompile.program, oneBar, {
    inputs: new Map([[0, { Int: integer }]]),
  });
  assert(
    integerRun.plots[0]?.values?.[0] === 1,
    'exact integer input was rounded before VM comparison',
    integerRun,
  );
}

// The run seed, through each class and function that takes run options. The
// numbers are draws 0 and 1 of each seed, calculated outside of the package.
const randomSource = '//@version=6\nindicator("Random")\nplot(math.random())\n';
const randomCompile = compile(randomSource);
assert(randomCompile.success && randomCompile.program, 'random fixture did not compile', randomCompile);
const twoBars = { open: [1, 1], high: [1, 1], low: [1, 1], close: [1, 1], volume: [1, 1] };
const randomPrepared = new PreparedProgram(randomCompile.program);
const randomDataset = new PreparedDataset(
  Float64Array.from([...Array(10).fill(1), 1000, 2000]),
  { open: [], high: [], low: [], close: [], volume: [], time: [] },
);
const randomSession = (options) => {
  const live = new IncrementalSession(randomCompile.program, twoBars, options);
  const outcome = live.result();
  live.free();
  return outcome;
};
const randomRoutes = {
  runProgram: (options) => runProgram(randomCompile.program, twoBars, options),
  compileAndRun: (options) => compileAndRun(randomSource, twoBars, undefined, options),
  PreparedProgram: (options) => randomPrepared.runDataset(randomDataset, options, false),
  IncrementalSession: randomSession,
};
const seed42 = [0.7415648787718233, 0.1599103928769201];
const builtInSeed = [0.9843323055455528, 0.8873841623658728];
for (const [options, draws] of [
  [{ randomSeed: 42 }, seed42],
  [{ randomSeed: 42n }, seed42],
  [{ randomSeed: -7n }, [0.4223342175278125, 0.4786370309856862]],
  [{ randomSeed: 0 }, [0.8833108082136426, 0.43152799704850997]],
  [{ randomSeed: -(2n ** 63n) }, [0.2817192454992108, 0.7673286331466349]],
  [{ randomSeed: 2n ** 63n - 1n }, [0.16564699010451844, 0.9454956800914366]],
  [{ randomSeed: 9_007_199_254_740_993n }, [0.02094845469691875, 0.7108737905568498]],
  [{ randomSeed: null }, builtInSeed],
  [{ randomSeed: undefined }, builtInSeed],
  [{}, builtInSeed],
  [null, builtInSeed],
]) {
  for (const [route, call] of Object.entries(randomRoutes)) {
    const outcome = call(options);
    assert(
      outcome.runtimeErrors.length === 0 &&
      render(outcome.plots[0].values) === render(draws),
      `${route} did not draw from the run seed`,
      { options, values: outcome.plots[0]?.values },
    );
  }
}
for (const randomSeed of [
  1.5, NaN, Infinity, 2 ** 53, 2n ** 63n, -(2n ** 63n) - 1n, '42', true, [42], {},
]) {
  for (const [route, call] of Object.entries(randomRoutes)) {
    expectThrow(`${route} run seed ${String(randomSeed)}`, 'invalid run options', () => call({ randomSeed }));
  }
}
randomDataset.free();
randomPrepared.free();

// The clock that `timenow` reads, through each class and function that takes run
// options, and on live ticks.
const clockSource = '//@version=6\nindicator("Clock")\nplot(timenow)\n';
const clockCompile = compile(clockSource);
assert(clockCompile.success && clockCompile.program, 'clock fixture did not compile', clockCompile);
const lastClose = 1_700_086_400_000;
const clockPrepared = new PreparedProgram(clockCompile.program);
const clockDataset = new PreparedDataset(
  Float64Array.from([1, 1, 1, 1, 1, lastClose - 86_400_000]),
  { open: [], high: [], low: [], close: [], volume: [], time: [] },
);
const clockRoutes = {
  runProgram: (options) => runProgram(clockCompile.program, oneBar, options),
  compileAndRun: (options) => compileAndRun(clockSource, oneBar, undefined, options),
  PreparedProgram: (options) => clockPrepared.runDataset(clockDataset, options, false),
  IncrementalSession: (options) => {
    const live = new IncrementalSession(clockCompile.program, oneBar, options);
    const outcome = live.result();
    live.free();
    return outcome;
  },
};
for (const [options, value] of [
  [{ timeNow: 1_700_000_000_123 }, 1_700_000_000_123],
  [{ timeNow: 1_700_000_000_123n }, 1_700_000_000_123],
  [{ timeNow: -5 }, -5],
  [{ timeNow: null }, lastClose],
  [{}, lastClose],
  [null, lastClose],
]) {
  for (const [route, call] of Object.entries(clockRoutes)) {
    const outcome = call(options);
    assert(
      outcome.runtimeErrors.length === 0 && outcome.plots[0].values[0] === value,
      `${route} did not read the run clock`,
      { options, values: outcome.plots[0]?.values },
    );
  }
}
const badClocks = [1.5, NaN, Infinity, 2 ** 53, 2n ** 63n, '7', true, [7], {}];
for (const timeNow of badClocks) {
  for (const [route, call] of Object.entries(clockRoutes)) {
    expectThrow(`${route} run clock ${String(timeNow)}`, 'invalid run options', () => call({ timeNow }));
  }
}
const clockSession = new IncrementalSession(clockCompile.program, oneBar, { timeNow: 1_000 });
const clockTick = (timeNow) => ({
  barIndex: 1, open: 1, high: 1, low: 1, close: 1, volume: 1, time: lastClose, isBarClose: false, timeNow,
});
for (const [timeNow, value] of [[null, 1_000], [2_000, 2_000], [3_000n, 3_000], [null, 3_000]]) {
  const outcome = clockSession.advance([clockTick(timeNow)]);
  assert(
    outcome.runtimeErrors.length === 0 && render(outcome.plots[0].values) === render([1_000, value]),
    'a tick did not set the clock',
    { timeNow, outcome },
  );
}
for (const timeNow of badClocks) {
  expectThrow(`tick clock ${String(timeNow)}`, 'invalid realtime ticks', () => clockSession.advance([clockTick(timeNow)]));
}
clockSession.free();
clockDataset.free();
clockPrepared.free();

expectThrow('plain-object input map', 'invalid run options', () => runProgram(inputProgram, oneBar, {
  inputs: { '0': { Int: 2 } },
}));
expectThrow('raw-scalar input value', 'invalid run options', () => runProgram(inputProgram, oneBar, {
  inputs: new Map([[0, 2]]),
}));
expectThrow('multiple input value tags', 'invalid run options', () => runProgram(inputProgram, oneBar, {
  inputs: new Map([[0, { Int: 2, Float: 2 }]]),
}));

const externalCompile = compile(pine(`//@version=6
indicator("External source")
selected = input.source(close)
plot(selected)
`));
assert(externalCompile.success && externalCompile.program, 'external-source fixture did not compile', externalCompile);
const externalRef = { scriptId: 'upstream', plotSlot: 0, plotLabel: 'Signal' };
const externalRun = runProgram(externalCompile.program, oneBar, {
  inputs: new Map([[0, { ExternalSource: externalRef }]]),
  externalSources: new Map([[0, { source: externalRef, values: [42] }]]),
});
assert(
  externalRun.runtimeErrors.length === 0 &&
  externalRun.plots[0]?.values?.[0] === 42,
  'external source Map contract failed',
  externalRun,
);
expectThrow('plain-object external source map', 'invalid run options', () => runProgram(
  externalCompile.program,
  oneBar,
  {
    inputs: new Map([[0, { ExternalSource: externalRef }]]),
    externalSources: { 0: { source: externalRef, values: [42] } },
  },
));

const namespaceRun = compileAndRun(pine(`//@version=6
indicator("Namespace keys")
plot(syminfo.recommendations_buy_strong)
plot(dividends.future_amount)
plot(syminfo.main_tickerid == "NASDAQ:AAPL" ? 1.0 : 0.0)
`), {
  ...oneBar,
  syminfo: {
    main_tickerid: 'NASDAQ:AAPL',
    recommendations_buy_strong: 3n,
  },
  upcomingEvents: { dividends_future_amount: 0.24 },
});
assert(
  namespaceRun.runtimeErrors.length === 0 &&
  namespaceRun.plots[0]?.values?.[0] === 3 &&
  namespaceRun.plots[1]?.values?.[0] === 0.24 &&
  namespaceRun.plots[2]?.values?.[0] === 1,
  'namespace-derived snake_case keys changed',
  namespaceRun,
);

const malformed = compileAndRun(source, {
  open: [1], high: [], low: [1], close: [1], volume: [1],
});
assert(
  malformed.runtimeErrors[0]?.kind === 'malformed_market_data',
  'malformed data did not return a structured runtime error',
  malformed,
);

const csaw = compileProgramToWasm(result.program);
assert(
  !('unsupported' in csaw) && csaw.wasm instanceof Uint8Array,
  'CSAW compile did not return a typed module',
  csaw,
);
const twoPlots = compile(pine(`//@version=6
indicator("Two plots")
plot(close)
plot(open)
`));
assert(twoPlots.success && twoPlots.program, 'standalone WebAssembly refusal fixture did not compile', twoPlots);
const refused = compileStandaloneWasmProgram(twoPlots.program, { module_type: 'strategy' });
const refusedWithNullOptions = compileStandaloneWasmProgram(twoPlots.program, {
  module_type: 'strategy',
  signal_plot: null,
  signal_semantics: null,
  max_collection_elements: null,
});
assert(
  'refused' in refused && refused.refused.code === 'StandaloneWasmNoDesignatedPlot',
  'standalone WebAssembly ineligibility did not return the typed refusal union',
  refused,
);
assert(
  'refused' in refusedWithNullOptions &&
  refusedWithNullOptions.refused.code === refused.refused.code,
  'nullable standalone WebAssembly options did not behave like omission',
  refusedWithNullOptions,
);
const bigintSignalPlot = compileStandaloneWasmProgram(twoPlots.program, {
  module_type: 'strategy',
  signal_plot: 0n,
});
assert(
  !('refused' in bigintSignalPlot) && bigintSignalPlot.signalPlot === 0,
  'bigint signal plot index did not reach the standalone WebAssembly compiler',
  bigintSignalPlot,
);

const residentCompiled = compile(pine(`//@version=6
strategy("Resident columns", initial_capital=10000)
if bar_index == 0
    strategy.entry("L", strategy.long, qty=1)
if bar_index == 1
    strategy.close_all()
plot(close - close[1], color=color.red)
`));
assert(residentCompiled.success && residentCompiled.program, 'resident fixture did not compile');
const resident = new PreparedProgram(residentCompiled.program);
const residentMarket = {
  open: [10, 12, 11], high: [10, 12, 11], low: [10, 12, 11],
  close: [10, 12, 11], volume: [1, 1, 1], time: [1000, 2000, 3000],
};
const columns = Float64Array.from([
  ...residentMarket.open, ...residentMarket.high, ...residentMarket.low,
  ...residentMarket.close, ...residentMarket.volume, ...residentMarket.time,
]);
const metadata = { open: [], high: [], low: [], close: [], volume: [], time: [] };
const expectedResident = runProgram(residentCompiled.program, residentMarket);
const withoutTiming = ({ runMs, ...value }) => render(value);
assert(
  withoutTiming(resident.runColumns(columns, metadata, null, false)) === withoutTiming(expectedResident),
  'resident full output differs from runProgram output',
);
const dataset = new PreparedDataset(columns, metadata);
assert(dataset.barCount() === 3 && dataset.primaryBytes() === 144, 'resident data ownership metadata');
for (let trial = 0; trial < 32; trial++) {
  assert(withoutTiming(resident.runDataset(dataset, null, false)) === withoutTiming(expectedResident), 'resident data leaked strategy state');
}
const originalColumns = columns.slice();
columns[0] += 5;
metadata.mintick = 0.5;
assert(withoutTiming(resident.runDataset(dataset, null, false)) === withoutTiming(expectedResident), 'resident data aliases caller input');
columns.set(originalColumns);
delete metadata.mintick;
const limitedDataset = resident.runDataset(dataset, {maxInstructionsPerBar: 1}, true);
assert(limitedDataset.runtimeErrors.length > 0, 'resident data lost execution limits');
assert(withoutTiming(resident.runDataset(dataset, null, false)) === withoutTiming(expectedResident), 'resident data failed to recover after a budget error');
expectThrow('empty resident data', '1 to 1000000 bars', () => new PreparedDataset(new Float64Array(), metadata));
expectThrow('oversize resident data', '1 to 1000000 bars', () => new PreparedDataset(new Float64Array(6000006), metadata));
expectThrow('malformed resident data', 'six equal lanes', () => new PreparedDataset(columns.subarray(1), metadata));
expectThrow('ambiguous resident data', 'primary metadata lanes must be empty', () => new PreparedDataset(columns, residentMarket));
const fractionalDatasetTime = columns.slice(); fractionalDatasetTime[15] = 1.5;
expectThrow('resident data time', 'safe integer', () => new PreparedDataset(fractionalDatasetTime, metadata));
const parameterSource = compile(pine('indicator("Dataset parameters")\nscale=input.float(1)\nplot(close*scale)'));
assert(parameterSource.success && parameterSource.program, 'dataset parameter source');
const parameterProgram = new PreparedProgram(parameterSource.program);
for (const scale of [1, 2, -3, 1]) {
  const actual = parameterProgram.runDataset(dataset, {inputs: new Map([[0, {Float: scale}]])}, true);
  assert(render(Array.from(actual.plots[0].values)) === render(residentMarket.close.map(v => v * scale)), 'dataset changing inputs');
}
parameterProgram.free();
const datasetNumeric = resident.runDataset(dataset, null, true);
const savedDatasetNumeric = datasetNumeric.plots[0].values.slice();
dataset.free();
assert(savedDatasetNumeric.every((v, i) => Object.is(v, datasetNumeric.plots[0].values[i])), 'resident data output ownership');
const numeric = resident.runColumns(columns, metadata, undefined, true);
assert(numeric.plots[0].values instanceof Float64Array, 'numeric plot is not a bulk array');
assert(numeric.strategy.equity instanceof Float64Array, 'numeric equity is not a bulk array');
assert(numeric.strategy.marginUsed instanceof Float64Array, 'numeric margin is not a bulk array');
assert(
  render(Array.from(numeric.plots[0].values)) === render(expectedResident.plots[0].values) &&
  render(Array.from(numeric.strategy.equity)) === render(expectedResident.strategy.equity) &&
  render(numeric.strategy.trades) === render(expectedResident.strategy.trades),
  'numeric projection lost complete result data',
);
assert(!Object.hasOwn(numeric.plots[0], 'colors'), 'numeric projection retained the color serialization');
const saved = numeric.plots[0].values.slice();
expectThrow('resident malformed columns', 'six equal lanes', () => resident.runColumns(columns.subarray(1), metadata, null, true));
expectThrow('resident ambiguous metadata', 'primary metadata lanes must be empty', () => resident.runColumns(columns, residentMarket, null, true));
const badTimes = columns.slice();
badTimes[15] = 1.5;
expectThrow('resident fractional time', 'safe integer', () => resident.runColumns(badTimes, metadata, null, true));
const limitedResident = resident.runColumns(columns, metadata, { maxInstructionsPerBar: 1 }, true);
assert(limitedResident.runtimeErrors.length > 0, 'resident evaluation lost its instruction budget');
assert(
  withoutTiming(resident.runColumns(columns, metadata, null, false)) === withoutTiming(expectedResident),
  'resident evaluation did not recover with fresh state',
);
const changedColumns = columns.slice();
for (const index of [0, 3, 6, 9]) changedColumns[index] += 5;
resident.runColumns(changedColumns, metadata, null, true);
resident.free();
assert(saved.every((value, index) => Object.is(value, numeric.plots[0].values[index])), 'numeric output aliases reused or released Wasm memory');
expectThrow('invalid resident program', 'invalid program', () => new PreparedProgram({}));

const session = new IncrementalSession(result.program, oneBar);
assert(session.result().barsExecuted === 1, 'incremental result contract failed');
session.free();
const host = new AotHost(result.program, oneBar);
assert(Array.isArray(host.drainLogs()), 'AOT log drain contract failed');
assert(Array.isArray(host.drainAlerts()), 'AOT alert drain contract failed');
host.free();

const search = searchFiles(
  [{ path: 'main.pine', content: source }],
  'plot',
  { caseSensitive: false, wholeWord: true, isRegex: false, maxResults: 20 },
);
assert(search.total === 1n && search.files[0]?.matches[0]?.line === 2n, 'search integer contract changed', search);
