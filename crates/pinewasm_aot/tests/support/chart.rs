//! The linked chart loader shared by the differential tests and benchmark.
use pinewasm_aot::{header, status, AotModule};
use pinewasm_csil::CsilProgram;
use pinewasm_hir::InputValue;
use pinewasm_vm::{MarketData, RunOptions};
use serde_json::Value as Json;

/// `chartCommand` operations (`runtime/src/chart.rs`, `mod command`).
pub(super) mod command {
    pub const TAKE_ERROR: i32 = 0;
    pub const ABI_MISMATCH: i32 = 1;
    pub const DRAIN_LOGS: i32 = 2;
    pub const DRAIN_ALERTS: i32 = 3;
    pub const DRAIN_STRATEGY: i32 = 4;
    pub const DRAIN_DRAWINGS: i32 = 5;
    pub const DISPLAY_STYLES: i32 = 6;
    pub const COLOR_SERIES: i32 = 7;
    pub const INIT_ERROR: i32 = 9;
}

pub(super) fn u32_at(memory: &[u8], offset: u32) -> u32 {
    let at = offset as usize;
    u32::from_le_bytes(memory[at..at + 4].try_into().unwrap())
}

/// A linked chart module as the engine holds it once it has parsed it: what
/// a host caches. An instance runs once, so a case that runs one module many
/// times instantiates it from here each time.
pub(super) struct Loaded {
    engine: wasmi::Engine,
    parsed: wasmi::Module,
}

impl Loaded {
    pub(super) fn new(module: &AotModule) -> Loaded {
        let engine = wasmi::Engine::default();
        let parsed = wasmi::Module::new(&engine, &module.wasm[..]).expect("wasmi accepts it");
        Loaded { engine, parsed }
    }
}

/// A linked chart module, instantiated with nothing to import.
pub(super) struct Chart {
    pub(super) store: wasmi::Store<()>,
    pub(super) instance: wasmi::Instance,
    pub(super) memory: wasmi::Memory,
}

impl Chart {
    pub(super) fn new(module: &AotModule) -> Chart {
        Chart::instantiate(&Loaded::new(module))
    }

    pub(super) fn instantiate(loaded: &Loaded) -> Chart {
        let (engine, parsed) = (&loaded.engine, &loaded.parsed);
        let mut store = wasmi::Store::new(engine, ());
        let instance = <wasmi::Linker<()>>::new(engine)
            .instantiate_and_start(&mut store, parsed)
            .expect("a linked chart module instantiates against an empty linker");
        let memory = instance
            .get_memory(&store, "memory")
            .expect("memory export");
        Chart {
            store,
            instance,
            memory,
        }
    }

    pub(super) fn prepare(&mut self, bars: usize) -> i32 {
        self.instance
            .get_typed_func::<i32, i32>(&self.store, "prepare")
            .expect("prepare export")
            .call(&mut self.store, bars as i32)
            .expect("prepare does not trap")
    }

    pub(super) fn run(&mut self) -> i32 {
        self.instance
            .get_typed_func::<(), i32>(&self.store, "run")
            .expect("run export")
            .call(&mut self.store, ())
            .expect("run does not trap")
    }

    pub(super) fn alloc(&mut self, len: usize) -> u32 {
        self.instance
            .get_typed_func::<i32, i32>(&self.store, "chartAlloc")
            .expect("chartAlloc export")
            .call(&mut self.store, len as i32)
            .expect("chartAlloc does not trap") as u32
    }

    /// `chartInit` with `request`; the module's reason when it declines.
    pub(super) fn init(&mut self, request: &Json) -> Result<(), String> {
        let bytes = serde_json::to_vec(request).unwrap();
        let at = self.alloc(bytes.len()) as usize;
        assert_ne!(at, 0, "the request allocation succeeds");
        self.memory.data_mut(&mut self.store)[at..at + bytes.len()].copy_from_slice(&bytes);
        let status = self
            .instance
            .get_typed_func::<(i32, i32), i32>(&self.store, "chartInit")
            .expect("chartInit export")
            .call(&mut self.store, (at as i32, bytes.len() as i32))
            .expect("chartInit does not trap");
        if status == status::OK {
            return Ok(());
        }
        assert_eq!(status, status::ABI_MISMATCH, "a declined request reroutes");
        match self.command(command::INIT_ERROR, 0, 0, 0) {
            Ok(Json::String(reason)) => Err(reason),
            other => panic!("a declined chartInit leaves its reason, got {other:?}"),
        }
    }

    /// The packed reply of `chartCommand`, before decoding.
    pub(super) fn command_raw(&mut self, op: i32, a: i32, b: i32, c: i32) -> u64 {
        self.instance
            .get_typed_func::<(i32, i32, i32, i32), i64>(&self.store, "chartCommand")
            .expect("chartCommand export")
            .call(&mut self.store, (op, a, b, c))
            .expect("chartCommand does not trap") as u64
    }

    /// One `chartCommand`: its JSON reply, or the module's `chartError`.
    pub(super) fn command(&mut self, op: i32, a: i32, b: i32, c: i32) -> Result<Json, String> {
        let packed = self.command_raw(op, a, b, c);
        let (at, len) = ((packed & 0xFFFF_FFFF) as usize, (packed >> 32) as usize);
        let memory = self.memory.data(&self.store);
        let reply: Json = serde_json::from_slice(&memory[at..at + len]).expect("a JSON reply");
        match reply.get("chartError") {
            Some(error) => Err(error.as_str().unwrap_or_default().to_string()),
            None => Ok(reply),
        }
    }

    pub(super) fn memory(&self) -> &[u8] {
        self.memory.data(&self.store)
    }

    pub(super) fn plot_lanes(&self, module: &AotModule, bars: usize) -> Vec<Vec<f64>> {
        let memory = self.memory();
        let plots_base = u32_at(memory, header::OFF_PLOTS_BASE) as usize;
        (0..module.layout.plot_count as usize)
            .map(|plot| {
                let base = plots_base + plot * 8 * bars;
                (0..bars)
                    .map(|bar| {
                        f64::from_le_bytes(
                            memory[base + bar * 8..base + bar * 8 + 8]
                                .try_into()
                                .unwrap(),
                        )
                    })
                    .collect()
            })
            .collect()
    }

    /// Write what a loader writes between `prepare` and `chartInit`: the
    /// builtin lanes, the numeric inputs and source lanes, and the budgets.
    /// String and color input cells are the linked host's to write, so they
    /// get a pattern no handle or color has.
    pub(super) fn load(
        &mut self,
        module: &AotModule,
        program: &CsilProgram,
        data: &MarketData,
        options: &RunOptions,
        bars: usize,
    ) {
        let memory = self.memory.data_mut(&mut self.store);
        assert_eq!(u32_at(memory, header::OFF_MAGIC), header::MAGIC);
        assert_eq!(u32_at(memory, header::OFF_ABI_VERSION), header::ABI_VERSION);
        let builtin_base = u32_at(memory, header::OFF_BUILTIN_BASE) as usize;
        let norm = |v: f64| if v.is_finite() { v } else { f64::NAN };
        let lanes: [&[f64]; 5] = [&data.open, &data.high, &data.low, &data.close, &data.volume];
        for (lane, values) in lanes.iter().enumerate() {
            let base = builtin_base + lane * 8 * bars;
            for (bar, value) in values.iter().take(bars).enumerate() {
                memory[base + bar * 8..base + bar * 8 + 8]
                    .copy_from_slice(&norm(*value).to_le_bytes());
            }
        }
        let time_base = builtin_base + 5 * 8 * bars;
        for bar in 0..bars {
            let time = if data.time.is_empty() {
                1_577_836_800_000i64 + (bar as i64) * 86_400_000
            } else {
                data.time[bar]
            } as f64;
            memory[time_base + bar * 8..time_base + bar * 8 + 8]
                .copy_from_slice(&time.to_le_bytes());
        }
        for (index, decl) in program.inputs.iter().enumerate() {
            let chosen = options
                .inputs
                .get(&decl.id)
                .filter(|v| std::mem::discriminant(*v) == std::mem::discriminant(&decl.defval))
                .unwrap_or(&decl.defval);
            let cell = match chosen {
                InputValue::Int(v) => v.to_le_bytes(),
                InputValue::Float(v) => v.to_le_bytes(),
                InputValue::Bool(b) => f64::from(u8::from(*b)).to_le_bytes(),
                InputValue::Enum { index, .. } => i64::from(*index).to_le_bytes(),
                _ => 0x5A5A_5A5A_5A5A_5A5Au64.to_le_bytes(),
            };
            let at = header::SIZE as usize + index * 8;
            memory[at..at + 8].copy_from_slice(&cell);
        }
        for (lane, &input) in module.layout.source_inputs.iter().enumerate() {
            let decl = program
                .inputs
                .iter()
                .find(|decl| decl.id == input)
                .expect("source input declaration");
            let series = match (options.inputs.get(&input), &decl.defval) {
                (Some(InputValue::Source(series)), _) if series.is_input_source() => series,
                (_, InputValue::Source(series)) => series,
                _ => panic!("source input {input} has a non-source default"),
            };
            let base = builtin_base + (6 + lane) * 8 * bars;
            for bar in 0..bars {
                let value = norm(source_sample(data, *series, bar));
                memory[base + bar * 8..base + bar * 8 + 8].copy_from_slice(&value.to_le_bytes());
            }
        }
        let budget = header::OFF_BUDGET_PER_BAR as usize;
        memory[budget..budget + 8].copy_from_slice(&options.max_instructions_per_bar.to_le_bytes());
        let run_budget = u32_at(memory, header::OFF_SCRATCH_BASE) as usize
            + header::SCRATCH_OFF_BUDGET_PER_RUN as usize;
        memory[run_budget..run_budget + 8]
            .copy_from_slice(&options.max_instructions_per_run.to_le_bytes());
        let mintick = header::OFF_MINTICK as usize;
        memory[mintick..mintick + 8].copy_from_slice(&data.mintick.to_le_bytes());
        let elements = header::OFF_MAX_ELEMS as usize;
        memory[elements..elements + 8]
            .copy_from_slice(&(options.max_collection_elements as u64).to_le_bytes());
        let objects = header::OFF_MAX_OBJS as usize;
        memory[objects..objects + 8]
            .copy_from_slice(&pinewasm_aot::heap_defaults::MAX_OBJECTS.to_le_bytes());
    }
}

fn source_sample(data: &MarketData, series: pinewasm_hir::BuiltinSeries, bar: usize) -> f64 {
    use pinewasm_hir::BuiltinSeries as B;
    let (o, h, l, c) = (
        data.open[bar],
        data.high[bar],
        data.low[bar],
        data.close[bar],
    );
    match series {
        B::Open => o,
        B::High => h,
        B::Low => l,
        B::Close => c,
        B::Volume => data.volume[bar],
        B::Hl2 => h.midpoint(l),
        B::Hlc3 => (h + l + c) / 3.0,
        B::Ohlc4 => (o + h + l + c) / 4.0,
        B::Hlcc4 => (h + l + c + c) / 4.0,
        other => panic!("unsupported source input series {other:?}"),
    }
}

/// The request a loader passes to `chartInit`.
pub(super) fn request(data: &MarketData, options: &RunOptions, bars: usize) -> Json {
    serde_json::from_str(&pinewasm_vm::chart_request_json(data, options, bars)).unwrap()
}
