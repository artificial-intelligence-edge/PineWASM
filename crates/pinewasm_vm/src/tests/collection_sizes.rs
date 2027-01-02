//! How large one array, matrix or map may get, and the run's budget of live
//! elements beside it. Expected sizes are written out from the limits: 100,000
//! elements for an array or matrix, 50,000 pairs for a map.
use super::{compile, data_from_close, floats, run};
use crate::{RunOptions, RunOutcome, RuntimeErrorKind};
use pinewasm_hir::CollectionFunc as F;
use pinewasm_mir::{ElemType, HandleId, Heap, HeapObj, Value};

const SIZE: &str = "collection size limit exceeded: ";

fn outcome(body: &str, bars: usize, options: &RunOptions) -> RunOutcome {
    let source = format!("//@version=6\nindicator(\"C\", overlay = true)\n{body}");
    run(
        &compile(&source),
        &data_from_close(&vec![1.0; bars]),
        options,
    )
}

/// The last value of each plot of `body` after `bars` bars.
fn last(body: &str, bars: usize) -> Vec<Option<f64>> {
    let outcome = outcome(body, bars, &RunOptions::default());
    assert!(outcome.errors.is_empty(), "{body}: {:?}", outcome.errors);
    let plots = outcome.plots.iter();
    plots.map(|plot| floats(&plot.values)[bars - 1]).collect()
}

/// The message that stops `body` on its first bar.
fn refusal(body: &str, options: &RunOptions) -> String {
    let outcome = outcome(body, 2, options);
    let [error] = outcome.errors.as_slice() else {
        panic!("{body}: {:?}", outcome.errors)
    };
    assert_eq!(
        error.kind,
        RuntimeErrorKind::CollectionLimitExceeded,
        "{body}"
    );
    assert_eq!(error.bar_index, Some(0), "{body}");
    error.message.clone()
}

#[test]
fn an_array_grows_to_100_000_elements_and_no_further() {
    for grow in [
        "array.push(a, 2.0)",
        "array.unshift(a, 2.0)",
        "array.insert(a, 7, 2.0)",
        "array.concat(a, array.from(2.0))",
    ] {
        let start = "a = array.new_float(99999, 1.0)\n";
        let read = "plot(array.size(a))\nplot(array.sum(a))\n";
        assert_eq!(
            last(&format!("{start}{grow}\n{read}"), 1),
            [Some(100_000.0), Some(100_001.0)],
            "{grow}"
        );
        assert_eq!(
            refusal(
                &format!("{start}{grow}\n{grow}\n{read}"),
                &RunOptions::default()
            ),
            format!("{SIZE}an array can hold 100000 elements, and this one would hold 100001"),
            "{grow}"
        );
        // Room made by removing an element can be used again.
        let again = format!("{start}{grow}\narray.pop(a)\n{grow}\nplot(array.size(a))\n");
        assert_eq!(last(&again, 1), [Some(100_000.0)], "{grow}");
    }
    assert_eq!(
        last("plot(array.size(array.new_float(100000)))\n", 1),
        [Some(100_000.0)]
    );
    assert_eq!(
        refusal(
            "plot(array.size(array.new_float(100001)))\n",
            &RunOptions::default()
        ),
        format!("{SIZE}an array can hold 100000 elements, and this one would hold 100001"),
    );
    // The source string reaches its own limit first. The split preflight
    // for an oversized host value is exercised directly in the VM tests.
    let too_big = outcome(
        r#"plot(array.size(str.split(str.repeat("a,", 100000), ",")))"#,
        1,
        &RunOptions::default(),
    );
    assert_eq!(too_big.errors.len(), 1);
    assert_eq!(
        too_big.errors[0].kind,
        RuntimeErrorKind::StringLimitExceeded
    );
}

#[test]
fn a_matrix_grows_to_100_000_elements_and_no_further() {
    for (start, grow, next) in [
        (
            "matrix.new<float>(999, 100, 1.0)",
            "matrix.add_row(m, 999)",
            100_100,
        ),
        (
            "matrix.new<float>(1000, 99, 1.0)",
            "matrix.add_col(m, 99)",
            101_000,
        ),
        (
            "matrix.new<float>(999, 100, 1.0)",
            "matrix.concat(m, matrix.new<float>(1, 100, 1.0))",
            100_100,
        ),
    ] {
        let start = format!("m = {start}\n{grow}\n");
        let read = "plot(matrix.elements_count(m))\n";
        assert_eq!(
            last(&format!("{start}{read}"), 1),
            [Some(100_000.0)],
            "{grow}"
        );
        assert_eq!(
            refusal(
                &format!("{start}{grow}\n{read}").replace("(m, 999)", "(m, matrix.rows(m))"),
                &RunOptions::default()
            ),
            format!("{SIZE}a matrix can hold 100000 elements, and this one would hold {next}"),
            "{grow}"
        );
    }
    let ones = |rows: usize, cols: usize| format!("matrix.new<float>({rows}, {cols}, 1.0)");
    for (create, size) in [
        (ones(1000, 100), None),
        (ones(1001, 100), Some(100_100)),
        (
            format!("matrix.kron({}, {})", ones(1, 2), ones(1000, 50)),
            None,
        ),
        (
            format!("matrix.kron({}, {})", ones(1, 2), ones(1000, 51)),
            Some(102_000),
        ),
        (
            format!("matrix.mult({}, {})", ones(1000, 1), ones(1, 100)),
            None,
        ),
        (
            format!("matrix.mult({}, {})", ones(1001, 1), ones(1, 100)),
            Some(100_100),
        ),
    ] {
        let body = format!("plot(matrix.elements_count({create}))\n");
        match size {
            None => assert_eq!(last(&body, 1), [Some(100_000.0)], "{create}"),
            Some(size) => assert_eq!(
                refusal(&body, &RunOptions::default()),
                format!("{SIZE}a matrix can hold 100000 elements, and this one would hold {size}"),
                "{create}"
            ),
        }
    }
}

#[test]
fn a_refused_matrix_keeps_its_cells_and_charges_nothing() {
    let program = compile("indicator(\"C\")\nplot(close)\n");
    let data = data_from_close(&[1.0]);
    let options = RunOptions::default();
    let mut vm = crate::Vm::new(&program, &data, &options).expect("a VM");
    let full = HeapObj::Matrix {
        elem_ty: ElemType::Float,
        rows: 1_000,
        cols: 100,
        items: vec![Value::Float(0.5); 100_000],
    };
    let row = HeapObj::Matrix {
        elem_ty: ElemType::Float,
        rows: 1,
        cols: 100,
        items: vec![Value::Float(0.5); 100],
    };
    let handle = vm.heap.alloc(full.clone()).expect("a full matrix");
    let matrix = Value::Ref(handle);
    let row = Value::Ref(vm.heap.alloc(row).expect("a row"));
    for (func, args) in [
        (
            F::MatrixAddRow,
            vec![matrix.clone(), Value::Int(0), Value::Na],
        ),
        (
            F::MatrixAddCol,
            vec![matrix.clone(), Value::Int(0), Value::Na],
        ),
        (F::MatrixConcat, vec![matrix.clone(), row]),
    ] {
        let error = vm.call_collection(func, &args, 0).expect_err("too large");
        assert_eq!(
            error.kind,
            RuntimeErrorKind::CollectionLimitExceeded,
            "{func:?}"
        );
        assert!(
            error.message.starts_with(SIZE),
            "{func:?}: {}",
            error.message
        );
        assert_eq!(
            (vm.heap.live_elements(), vm.heap.len()),
            (100_100, 2),
            "{func:?}"
        );
        assert_eq!(vm.heap.get(handle), Some(&full), "{func:?}");
    }
}

#[test]
fn a_map_holds_50_000_pairs() {
    let program = compile("indicator(\"C\")\nplot(close)\n");
    let data = data_from_close(&[1.0]);
    let options = RunOptions::default();
    let mut vm = crate::Vm::new(&program, &data, &options).expect("a VM");
    let mut map = |keys: std::ops::Range<i64>| {
        let entries = keys
            .map(|key| (Value::Int(key), Value::Float(0.5)))
            .collect();
        let map = HeapObj::Map {
            key_ty: ElemType::Int,
            val_ty: ElemType::Float,
            entries,
        };
        Value::Ref(vm.heap.alloc(map).expect("a map"))
    };
    let (full, known, one_new) = (map(0..49_999), map(0..10), map(49_999..50_001));
    let mut call = |func, args: &[Value]| vm.call_collection(func, args, 0);
    let size = Ok(Value::Int(50_000));
    let refused = |result: Result<Value, crate::RuntimeError>| {
        let error = result.expect_err("a map that is too large");
        assert_eq!(error.kind, RuntimeErrorKind::CollectionLimitExceeded);
        assert_eq!(
            error.message,
            format!("{SIZE}a map can hold 50000 pairs, and this one would hold 50001")
        );
    };
    let put = |key: i64| [full.clone(), Value::Int(key), Value::Float(1.5)];
    call(F::MapPut, &put(49_999)).expect("the last pair");
    assert_eq!(call(F::MapSize, std::slice::from_ref(&full)), size);
    refused(call(F::MapPut, &put(50_000)));
    refused(call(F::MapPutAll, &[full.clone(), one_new]));
    assert_eq!(call(F::MapSize, std::slice::from_ref(&full)), size);
    // Pairs whose keys it has already replace the old values.
    call(F::MapPut, &put(7)).expect("a known key");
    call(F::MapPutAll, &[full.clone(), known]).expect("known keys");
    assert_eq!(call(F::MapSize, std::slice::from_ref(&full)), size);
    let copy = call(F::MapCopy, std::slice::from_ref(&full)).expect("a copy of a full map");
    assert_eq!(call(F::MapSize, &[copy]), size);
    call(F::MapRemove, &[full.clone(), Value::Int(3)]).expect("a known key");
    call(F::MapPut, &put(50_000)).expect("room for one");
    assert_eq!(call(F::MapSize, &[full]), size);
}

#[test]
fn collections_and_objects_do_not_share_a_small_limit() {
    let two = "a = array.new_float(60000, 1.0)\nb = array.new_float(60000, 1.0)\nplot(array.size(a) + array.size(b))\n";
    assert_eq!(last(two, 3), [Some(120_000.0)]);
    // 110,000 elements: each field of an object counts as one.
    let fields: String = (0..10)
        .map(|field| format!("    float f{field} = 1\n"))
        .collect();
    let objects = format!(
        "type P\n{fields}var ids = array.new<P>()\nif bar_index == 0\n    for k = 1 to 10000\n        ids.push(P.new())\nplot(ids.size())\n"
    );
    assert_eq!(last(&objects, 2), [Some(10_000.0)]);
    // A drawing id kept for every bar keeps the drawing's fields as well.
    for create in [
        "line.new(bar_index, close, bar_index, close)",
        "label.new(bar_index, close)",
    ] {
        let drawing = create.split('.').next().expect("a type");
        let kept =
            format!("var ids = array.new<{drawing}>()\nids.push({create})\nplot(ids.size())\n");
        assert_eq!(last(&kept, 12_000), [Some(12_000.0)], "{create}");
    }
}

#[test]
fn the_run_keeps_a_budget_for_all_collections_and_objects() {
    assert_eq!(RunOptions::default().max_collection_elements, 4_000_000);
    let options = RunOptions {
        max_collection_elements: 250_000,
        ..RunOptions::default()
    };
    let arrays = |count: usize| {
        let one = |n: usize| format!("a{n} = array.new_float(100000, 1.0)\n");
        (0..count).map(one).collect::<String>() + "plot(array.size(a0))\n"
    };
    assert!(outcome(&arrays(2), 5, &options).errors.is_empty());
    assert_eq!(
        refusal(&arrays(3), &options),
        "collection element limit exceeded: adding 100000 element(s) would exceed the limit of 250000"
    );
    // A collection that is too large for its kind is named first.
    let options = RunOptions {
        max_collection_elements: 10,
        ..RunOptions::default()
    };
    assert!(refusal("a = array.new_float(100001)\nplot(1)\n", &options).starts_with(SIZE));
    assert!(refusal("a = array.new_float(100000)\nplot(1)\n", &options)
        .starts_with("collection element"));
}

#[test]
fn garbage_alone_never_reaches_a_limit() {
    // 70,000 collections or objects a bar, 2,170,000 in all, none live for
    // longer than its bar, under the default limits of 4,000,000 elements and
    // 1,000,000 objects.
    for (declare, make) in [
        ("", "a = array.from(close)\n        s += a.size()"),
        ("", "a = array.new<float>()\n        s += a.size()"),
        ("", "m = map.new<int, int>()\n        s += m.size()"),
        (
            "type P\n    float a\n    float b\n",
            "p = P.new(close, open)\n        s += p.a",
        ),
    ] {
        let body = format!(
            "{declare}float s = 0\nif bar_index < 31\n    for i = 1 to 70000\n        {make}\nplot(1)\n"
        );
        assert_eq!(last(&body, 32), [Some(1.0)], "{make}");
    }
}

/// The live elements at which the next collection is due, after one that left
/// `live` of a `budget`.
fn next_due(live: usize, budget: usize) -> usize {
    let mut heap = Heap::with_limits(budget, 1_000);
    let mut left = live;
    while left > 0 {
        let size = left.min(100_000);
        heap.alloc(HeapObj::Array {
            elem_ty: ElemType::Float,
            items: vec![Value::Na; size],
        })
        .expect("within the budget");
        left -= size;
    }
    crate::GcThresholds::after_collecting(&heap).elements
}

#[test]
fn a_collection_is_due_when_half_of_the_room_is_taken() {
    // Up to a budget of 100,000: half of what is left of it, and at least one
    // element.
    for budget in [0, 1, 2, 3, 100, 999, 1_000, 99_999, 100_000] {
        for live in [0, 1, budget / 3, budget / 2, budget - budget / 16, budget] {
            let live = live.min(budget);
            let expected = (live + (budget - live) / 2).max(1);
            assert_eq!(next_due(live, budget), expected, "{live} of {budget}");
        }
    }
    // A larger budget does not delay it while fewer than 100,000 are live.
    for live in [0, 1, 20_000, 60_000, 95_000, 99_998, 99_999] {
        for budget in [100_001, 250_000, 4_000_000] {
            let expected = (live + (100_000 - live) / 2).max(1);
            assert_eq!(next_due(live, budget), expected, "{live} of {budget}");
        }
    }
    // From there on a sixteenth of what is live is added first. While fewer
    // than 1,000,000 are live, that is at most half of the room in the budget;
    // with more, the budget may have less room than that.
    for (live, budget, expected) in [
        (100_000, 100_001, 100_000),
        (104_000, 110_000, 107_000),
        (142_000, 150_000, 146_000),
        (900_000, 920_000, 910_000),
        (999_999, 1_010_000, 1_004_999),
        (1_000_000, 1_010_000, 1_062_500),
        (100_000, 4_000_000, 106_250),
        (800_000, 4_000_000, 850_000),
        (3_600_000, 4_000_000, 3_825_000),
        (3_998_000, 4_000_000, 4_247_875),
    ] {
        assert_eq!(next_due(live, budget), expected, "{live} of {budget}");
    }
    // The budget of 1,000,000 objects follows the same rule and counts whole.
    let mut heap = Heap::with_limit(4_000_000);
    for (live, expected) in [(1, 500_000), (888_888, 944_444), (944_000, 1_003_000)] {
        while heap.len() < live {
            heap.alloc(HeapObj::Array {
                elem_ty: ElemType::Float,
                items: Vec::new(),
            })
            .expect("within the budget");
        }
        let due = crate::GcThresholds::after_collecting(&heap).objects;
        assert_eq!(due, expected, "{live} objects");
    }
}

#[test]
fn a_small_budget_stops_no_run_that_fits_in_it() {
    // Each bar leaves a few elements of garbage. All but 4,000 of 100,000
    // elements, 6,000 of 110,000 or 5 of 100 are kept: at half of the room
    // that is left the garbage is collected, long before it reaches the limit.
    for (budget, bars, body) in [
        (
            110_000,
            1_600,
            "var a = array.new_float(52000, 0.0)\nvar b = array.new_float(52000, 0.0)\n\
             t = array.from(open, high, low, close)\nplot(a.size() + b.size() + t.max())\n",
        ),
        (
            100_000,
            1_100,
            "var a = array.new_float(48000, 0.0)\nvar b = array.new_float(48000, 0.0)\n\
             t = array.from(open, high, low, close)\nplot(a.size() + b.size() + t.max())\n",
        ),
        (
            100,
            400,
            "var q = array.new<float>()\nq.push(close)\nif q.size() > 95\n    q.shift()\n\
             t = array.from(open, close)\nplot(q.size() + t.max())\n",
        ),
        (
            1_000,
            400,
            "var k = array.new_float(990, 1.0)\ng = array.new_float(10, 1.0)\n\
             plot(k.size() + g.size())\n",
        ),
    ] {
        let options = RunOptions {
            max_collection_elements: budget,
            ..RunOptions::default()
        };
        let outcome = outcome(body, bars, &options);
        assert!(outcome.errors.is_empty(), "{budget}: {:?}", outcome.errors);
    }
}

#[test]
fn a_run_that_keeps_nearly_all_of_a_large_budget_stops_at_the_limit() {
    // Arrays of 100,000 and a pad stay live, and each bar leaves 1,100
    // elements of garbage. A collection visits all that is live, so the next
    // one waits for a sixteenth of that. With 3,700,000 live that comes before
    // the limit, with 3,998,000 it does not: the run stops once the garbage of
    // two bars has taken the last 1,922, instead of collecting every bar.
    let run = |arrays: usize, pad: usize| {
        let body = format!(
            "type T\n    array<float> v\nvar k = array.new<T>()\nif bar_index < 1\n\
             \x20   for i = 1 to {arrays}\n        k.push(T.new(array.new_float(100000, close)))\n\
             var pad = array.new_float({pad}, 1.0)\ng = array.new_float(1100, close)\n\
             plot(k.size() + pad.size() + g.size())\n"
        );
        outcome(&body, 300, &RunOptions::default()).errors
    };
    assert_eq!(run(37, 0), []);
    let errors = run(39, 98_000);
    let [error] = errors.as_slice() else {
        panic!("{errors:?}")
    };
    assert_eq!(
        (error.kind, error.bar_index, error.message.as_str()),
        (
            RuntimeErrorKind::CollectionLimitExceeded,
            Some(2),
            "collection element limit exceeded: adding 1100 element(s) would exceed the limit of 4000000"
        )
    );
}

#[test]
fn a_collection_gives_its_memory_back_as_it_shrinks() {
    const FULL: usize = 2_000;
    let program = compile("indicator(\"C\")\nplot(close)\n");
    let data = data_from_close(&[1.0]);
    let mut vm = crate::Vm::new(&program, &data, &RunOptions::default()).expect("a VM");
    let array = HeapObj::Array {
        elem_ty: ElemType::Float,
        items: vec![Value::Float(0.5); FULL],
    };
    let map = HeapObj::Map {
        key_ty: ElemType::Int,
        val_ty: ElemType::Float,
        entries: (0..FULL as i64)
            .map(|key| (Value::Int(key), Value::Float(0.5)))
            .collect(),
    };
    let matrix = HeapObj::Matrix {
        elem_ty: ElemType::Float,
        rows: FULL,
        cols: 1,
        items: vec![Value::Float(0.5); FULL],
    };
    // How many elements a collection holds, and how many it has room for.
    let extent = |vm: &crate::Vm, handle| match vm.heap.get(handle).expect("a live collection") {
        HeapObj::Array { items, .. } | HeapObj::Matrix { items, .. } => {
            (items.len(), items.capacity())
        }
        HeapObj::Map { entries, .. } => (entries.len(), entries.capacity()),
        HeapObj::Object { .. } | HeapObj::ArrayView { .. } => {
            unreachable!("no object or slice is made")
        }
    };
    let first = [Value::Int(0)];
    for (func, collection, args) in [
        (F::ArrayPop, &array, &[][..]),
        (F::ArrayShift, &array, &[]),
        (F::ArrayRemove, &array, &first),
        (F::ArrayClear, &array, &[]),
        (F::MapClear, &map, &[]),
        (F::MatrixRemoveRow, &matrix, &first),
    ] {
        let handle = vm.heap.alloc(collection.clone()).expect("a collection");
        let args = [&[Value::Ref(handle)], args].concat();
        let mut moves = 0;
        while extent(&vm, handle).0 > 0 {
            let before = extent(&vm, handle).1;
            vm.call_collection(func, &args, 0).expect("not empty");
            let (len, room) = extent(&vm, handle);
            assert!(room <= (4 * len).max(4), "{func:?}: {room} for {len}");
            moves += usize::from(room != before);
        }
        // The room at least halves each time it changes.
        assert!((1..=11).contains(&moves), "{func:?}: {moves} moves");
    }
    let handle = vm.heap.alloc(map).expect("a map");
    for key in 0..FULL as i64 {
        vm.call_collection(F::MapRemove, &[Value::Ref(handle), Value::Int(key)], 0)
            .expect("a known key");
        let (len, room) = extent(&vm, handle);
        assert!(room <= (4 * len).max(4), "map.remove: {room} for {len}");
    }
    // Pushes and pops around the size where the room changes do not move the
    // elements each time.
    let handle = vm.heap.alloc(array).expect("an array");
    let receiver = [Value::Ref(handle)];
    while extent(&vm, handle).1 == FULL {
        vm.call_collection(F::ArrayPop, &receiver, 0)
            .expect("not empty");
    }
    let settled = extent(&vm, handle);
    assert_eq!(settled.0, FULL / 4);
    for _ in 0..1_000 {
        let push = [Value::Ref(handle), Value::Float(1.0)];
        vm.call_collection(F::ArrayPush, &push, 0).expect("room");
        assert_eq!(extent(&vm, handle).1, settled.1);
        vm.call_collection(F::ArrayPop, &receiver, 0)
            .expect("not empty");
        assert_eq!(extent(&vm, handle), settled);
    }
}

#[test]
fn a_collection_skips_the_series_that_never_held_a_reference() {
    // `x` is read up to 700 bars back and `y` through a window of any length,
    // but neither can hold a reference. `a` is read one bar back, and `late`
    // holds an array from bar 5 on. The interpreter runs the store to `a` and
    // the read of `x` after it as one step.
    let program = compile(
        "//@version=6\nindicator(\"C\", max_bars_back = 700)\nx = close + 1\ny = close + 2\n\
         a = array.new_float(2, close)\nz = x * 2\nb = a[1]\narray<float> late = na\nif bar_index >= 5\n    late := a\n\
         plot(z + x[bar_index % 3] + ta.highest(y, bar_index % 9 + 1))\n\
         plot(na(b) ? 0 : b.size())\nplot(na(late) ? 0 : late.size())\n",
    );
    let slot = |name: &str| {
        let slots = &program.series_slots;
        slots.iter().position(|slot| slot.name == name).expect(name)
    };
    let holds_refs = |bars: usize| {
        let data = data_from_close(&vec![1.0; bars]);
        let mut vm = crate::Vm::new(&program, &data, &RunOptions::default()).expect("a VM");
        let (_, errors) = vm.run_history();
        assert_eq!(errors, []);
        let held = ["x", "y", "a", "late"].map(|name| vm.holds_refs[slot(name)]);
        (vm, held)
    };
    assert_eq!(holds_refs(5).1, [false, false, true, false]);
    let (mut vm, held) = holds_refs(20);
    assert_eq!(held, [false, false, true, true]);
    // The arrays of the last two bars are what a later bar can read.
    let newest = vm.heap.arena_len() as u32 - 1;
    let mut roots = vm.gc_roots();
    roots.sort_unstable();
    roots.dedup();
    assert_eq!(roots, [HandleId(newest - 1), HandleId(newest)]);
    // The cells of the two number series are not read, whatever is in them.
    let stray = HandleId(0);
    for name in ["x", "y"] {
        for cell in &mut vm.user_slots[slot(name)] {
            *cell = Value::Ref(stray);
        }
    }
    assert!(!vm.gc_roots().contains(&stray));
}

#[test]
fn a_live_run_reaches_a_limit_where_a_history_run_does() {
    // An array is read one bar back, so a collection keeps the arrays of two
    // bars. A live run that kept three would stop at limits the history run
    // finishes at. Every tick repeats its bar's closing price.
    const BARS: usize = 60;
    let program = compile(
        "//@version=6\nindicator(\"C\")\nvar v = array.new_float(1, 1.0)\nfloat s = 0\n\
         g = array.new_float(bar_index % 31, close)\nh = g[1]\nif not na(h)\n    s += h.size()\n\
         if bar_index % 10 == 9\n    v.push(close)\nfor i = 1 to 15\n    t = array.from(close, i)\n    s += t.size()\n\
         plot(s + v.size() + g.size())\n",
    );
    let price = |bar: usize| 100.0 + (bar % 17) as f64;
    let feed = |bars: usize| data_from_close(&(0..bars).map(price).collect::<Vec<_>>());
    let ticks: Vec<_> = (BARS / 2 - 1..BARS)
        .flat_map(|bar| (0..3).map(move |k| super::tick(bar, price(bar), k == 2)))
        .collect();
    let (mut finished, mut stopped) = (0, 0);
    for limit in 1..=160 {
        let mut options = RunOptions {
            max_collection_elements: limit,
            ..RunOptions::default()
        };
        let history = run(&program, &feed(BARS), &options);
        options.realtime = Some(crate::RealtimeSim {
            ticks: ticks.clone(),
        });
        let live = run(&program, &feed(BARS / 2), &options);
        assert_eq!(history.errors, live.errors, "limit {limit}");
        if history.errors.is_empty() {
            assert_eq!(history.plots, live.plots, "limit {limit}");
            finished += 1;
        } else {
            stopped += 1;
        }
    }
    assert!(finished > 20 && stopped > 20, "{finished} {stopped}");
}
