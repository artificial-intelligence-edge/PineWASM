//! Edge cases of the extracted VM kernels (`vm_heap_ops`, `vm_gc_roots`,
//! `vm_int`, `vm_offset`, `vm_window`, `vm_ops`), the calendar arithmetic, the
//! resampler's index kernels, and the interpreter paths that reach them. Each
//! test states the exact result or error the kernel's contract promises.

mod calendar;
mod heap_ops;
mod resample;
mod runs;
mod scalar_ops;
mod vm_ops_contracts;
