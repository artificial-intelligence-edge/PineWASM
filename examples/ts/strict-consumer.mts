// @ts-expect-error The Program brand is private to the declaration module.
import { pineWasmProgram } from '@aiedge/pinewasm';
// @ts-expect-error InputValueTag is an implementation helper, not public API.
import type { InputValueTag } from '@aiedge/pinewasm';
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
  type InputValue,
  type MarketData,
  type NumericRunResult,
  type Program,
  type RunOptions,
  type RunResult,
} from '@aiedge/pinewasm';

const source = `//@version=6
indicator("Typed consumer")
length = input.int(2)
plot(close + length)
`;
const compiled = compile(source, { emitIl: true });
if (!compiled.program) throw new Error('expected a program');
const program: Program = compiled.program;
const market: MarketData = {
  open: [1, 2],
  high: [1, 2],
  low: [1, 2],
  close: [1, 2],
  volume: [1, 1],
  time: [1_700_000_000_000n, 1_700_000_060_000n],
  syminfo: {
    main_tickerid: 'NASDAQ:AAPL',
    recommendations_buy_strong: 3n,
    expirationDate: null,
  },
  upcomingEvents: { dividends_future_amount: 0.24 },
  footprintData: new Map([
    ['footprint/default', [{ buy_volume: 2, rows: [{ up_price: 3 }] }]],
  ]),
};
const taggedValues = [
  { Int: 2 },
  { Int: 9_007_199_254_740_993n },
  { Int: '9007199254740993' },
  { Float: 2.5 },
  { Bool: true },
  { String: 'value' },
  { Color: { r: 255, g: 0, b: 64, t: 25 } },
  { Source: 'Close' },
  { Source: 'Volume' },
  { ExternalSource: { scriptId: 'upstream', plotSlot: 0, plotLabel: 'Signal' } },
  { Enum: { name: 'Mode', index: 0, member: 'Fast', title: null } },
] satisfies ReadonlyArray<InputValue>;
const inputOverrides: Map<number, InputValue> = new Map([
  [0, taggedValues[0]],
]);
const runOptions: RunOptions = {
  maxInstructionsPerRun: 1_000_000n,
  randomSeed: -7n,
  timeNow: Date.now(),
  inputs: inputOverrides,
  externalSources: new Map([[0, {
    source: { scriptId: 'upstream', plotSlot: 0, plotLabel: 'Signal' },
    values: [null, 1],
  }]]),
};

const resident = new PreparedProgram(program);
const residentMetadata: MarketData = { open: [], high: [], low: [], close: [], volume: [], time: [] };
const residentResult: RunResult | NumericRunResult = resident.runColumns(new Float64Array(12), residentMetadata, runOptions, true);
const dataset = new PreparedDataset(new Float64Array(12), residentMetadata);
const datasetResult: RunResult | NumericRunResult = resident.runDataset(dataset, runOptions, true);
const datasetBars: number = dataset.barCount();
const datasetBytes: number = dataset.primaryBytes();
console.log(datasetResult, datasetBars, datasetBytes);
// @ts-expect-error A dataset requires numeric bulk transport.
new PreparedDataset([1, 2], residentMetadata);
// @ts-expect-error A resident dataset is an owned class, not raw MarketData.
resident.runDataset(residentMetadata, runOptions, true);
// @ts-expect-error Resident run options keep their object contract.
resident.runDataset(dataset, 5, true);
dataset.free();
console.log(residentResult.plots[0].values);
// @ts-expect-error A prepared program must come from the compiler's branded Program.
new PreparedProgram({ inputs: [] });
// @ts-expect-error Numeric columns use a Float64Array transport.
resident.runColumns([1, 2], residentMetadata, null, false);
// @ts-expect-error Run options retain their validated object contract.
resident.runColumns(new Float64Array(12), residentMetadata, 5, false);
resident.free();

const run: RunResult = runProgram(program, market, runOptions);
const combined: RunResult = compileAndRun(source, market, undefined, runOptions);
const csaw = compileProgramToWasm(program);
if ('unsupported' in csaw) console.log(csaw.unsupported);
else console.log(csaw.executionMode, csaw.wasm.byteLength);
const standalone_wasm = compileStandaloneWasmProgram(program, {
  module_type: 'strategy',
  signal_plot: 0n,
  signal_semantics: null,
  max_collection_elements: null,
});
if ('refused' in standalone_wasm) console.log(standalone_wasm.refused.code);
else console.log(standalone_wasm.moduleSha256, standalone_wasm.wasm.byteLength);

const session = new IncrementalSession(program, market, runOptions);
const advanced: RunResult = session.advance([{
  barIndex: 2,
  open: 3,
  high: 3,
  low: 3,
  close: 3,
  volume: 1,
  time: 1_700_000_120_000n,
  timeNow: 1_700_000_125_000n,
  isBarClose: true,
}]);
const current: RunResult = session.result();
session.free();

const host = new AotHost(program, market, runOptions, 2);
host.pure(0, 1, 2);
host.reset();
host.drainLogs();
host.drainAlerts();
host.drainDrawings();
host.takeError();
host.abiMismatch();
host.free();

const total: bigint = searchFiles(
  [{ path: 'main.pine', content: source }],
  'plot',
  { caseSensitive: false, wholeWord: true, isRegex: false, maxResults: 20 },
).total;
void init;
void run;
void combined;
void advanced;
void current;
void total;

// @ts-expect-error RunOptions.inputs requires a native Map contract.
const objectInputs: RunOptions = { inputs: { '0': { Int: 2 } } };
// @ts-expect-error A run seed is a number, a bigint or null, not a string.
const textSeed: RunOptions = { randomSeed: '7' };
// @ts-expect-error A clock is a number, a bigint or null, not a string.
const textClock: RunOptions = { timeNow: '7' };
// @ts-expect-error Input overrides are tagged; a raw scalar is invalid.
const scalarInputs: RunOptions = { inputs: new Map([[0, 2]]) };
// @ts-expect-error An externally tagged input value carries exactly one tag.
const multipleTags: InputValue = { Int: 2, Float: 2 };
// @ts-expect-error RunOptions.externalSources also requires a native Map.
const objectSources: RunOptions = { externalSources: { 0: { source: { scriptId: 'x', plotSlot: 0, plotLabel: 'x' }, values: [1] } } };
// @ts-expect-error Program values may only come from this package.
const fabricatedProgram: Program = { inputs: [] };
// @ts-expect-error Namespace-derived symbol keys stay snake_case.
const camelSymbol: MarketData = { open: [], high: [], low: [], close: [], volume: [], syminfo: { mainTickerid: 'wrong' } };
// @ts-expect-error standalone WebAssembly options intentionally use the protocol's snake_case keys.
compileStandaloneWasmProgram(program, { moduleType: 'strategy' });
// @ts-expect-error The two accepted CSIL flag spellings are mutually exclusive.
compile(source, { emitIl: true, emitCsil: true });
void objectInputs;
void textSeed;
void textClock;
void scalarInputs;
void multipleTags;
void objectSources;
void fabricatedProgram;
void camelSymbol;
