# Audit: is the standard library implementable in Tsootr alone?

The language reference promises that the standard library is written in Tsootr, with no C ([18](https://github.com/tsootr/book/blob/main/18-writing-libraries.md)). This audit checks that promise against the language as documented: for each feature a standard library page promises, which core-language mechanism implements it, and where none did. The focus is on the three pages that ask the most of the language: [simd](https://github.com/tsootr/lang/blob/main/docs/std/simd.md), [gpu](https://github.com/tsootr/lang/blob/main/docs/std/gpu.md) and [gpu/ops](https://github.com/tsootr/lang/blob/main/docs/std/gpu-ops.md).

Date: December 2026. There is no compiler yet, so this is a reading of the documentation, not a build.

## Result

Before this audit the promise did not hold. Three kinds of gaps were found:

1. **Nothing below the libraries could be written in Tsootr.** The runtime, sockets and files, and the GPU drivers need addresses, system calls and calls into C libraries. The language had none of these, and the only interop ([runtime](https://github.com/tsootr/reference/blob/main/runtime.md#interop)) is limited to plain values and banned in the standard library. *Fixed* by the [system layer](https://github.com/tsootr/reference/blob/main/system-layer.md), a restricted form of Tsootr that only `std/` and the runtime can use.
2. **Core-language features were used but never defined:** `comptime` parameters, generics over a length (`Mask<N>`), fixed memory layouts. *Fixed* in book chapters 4, 5, 9 and 15 and in the grammar.
3. **The SIMD and tile-kernel operations were too few** for the libraries the standard library promises (JSON, UTF-8, base64, image filters, AES-GCM, quantized matrix products, sampling on NPUs). *Fixed* by adding the missing operations.

After the fixes, every promised feature has a documented mechanism. What remains is listed under [open](#still-open) and [accepted](#accepted-dependencies-on-vendor-software).

## Findings

Status: **fixed** (the reference now defines it), **open** (flagged as a risk in [design and research](../research/design-and-research.md#known-risks-and-open-questions)), **accepted** (a dependency stated on purpose).

### A. Below the libraries

| # | Gap | Needed by | Status |
|---|---|---|---|
| A1 | No way to load a GPU driver and call it: the C APIs of CUDA, HIP, Vulkan and the Ascend runtime, and the Objective-C API of Metal, take structs by address, output parameters and callbacks. User interop allows none of these and links at build time | [gpu](https://github.com/tsootr/lang/blob/main/docs/std/gpu.md#implementations) | fixed: [calling functions](https://github.com/tsootr/reference/blob/main/system-layer.md#calling-functions-of-the-operating-system-and-of-drivers), [per platform](https://github.com/tsootr/reference/blob/main/system-layer.md#per-platform) |
| A2 | The runtime (allocator, task stacks and switching, io_uring/kqueue/IOCP, signals, thread-local state, panic unwinding) needs memory pages, register save and restore, and system calls. The language has no addresses or system calls, and the docs didn't say what language the runtime is written in | [runtime](https://github.com/tsootr/reference/blob/main/runtime.md), every I/O module | fixed: [built-ins](https://github.com/tsootr/reference/blob/main/system-layer.md#processor-and-kernel-built-ins); E now says the runtime is system-layer Tsootr |
| A3 | Operating-system services: root certificates ([tls](https://github.com/tsootr/lang/blob/main/docs/std/tls.md)), the terminal's raw mode ([term](https://github.com/tsootr/lang/blob/main/docs/std/term.md)), subprocesses and signals ([os](https://github.com/tsootr/lang/blob/main/docs/std/os.md)), processor feature detection for `@multiversion`, GPU completion events in the reactor | tls, term, os, simd, gpu | fixed: [system layer](https://github.com/tsootr/reference/blob/main/system-layer.md) |
| A4 | Callbacks from C were unsupported (H, risk 3); driver debug messages and Metal completion handlers need them | gpu | fixed for the standard library (`@extern_callback`); still unsupported for user interop packages |
| A5 | Calling a library on a small task stack can overflow it | every driver call | fixed: the system layer switches to the worker's stack around foreign calls |

### B. Core language

| # | Gap | Needed by | Status |
|---|---|---|---|
| B1 | `comptime` parameters used (kernel tile sizes, `@tune`, `Simd.shuffle` "must be a compile-time constant") but absent from the grammar and from chapters 4 and 15 (then 03 and 13) | 18, simd, gpu/ops | fixed: [04](https://github.com/tsootr/book/blob/main/04-functions.md#compile-time-parameters), [grammar](https://github.com/tsootr/reference/blob/main/grammar.md#items), [15](https://github.com/tsootr/book/blob/main/15-metaprogramming.md#comptime-evaluation) |
| B2 | `Mask<N>` uses a value as a type parameter, which chapter 9 (then 06) forbade; no syntax for a function generic over a vector width; `Simd<[T; N]>` couldn't be declared in Tsootr | simd | fixed: length parameters `comptime N: Int` ([09](https://github.com/tsootr/book/blob/main/09-traits-and-generics.md#length-parameters)); `Simd<T, N>`. Open: whether lengths without arithmetic are enough (H, risk 12) |
| B3 | Vector, tile, buffer and kernel types can't be written in Tsootr, and nothing said they are built in. `F8E4M3`/`F8E5M2` lived in `gpu/ops` but `tile.dot` must know them | simd, 18, gpu/ops | fixed: [types the compiler implements](https://github.com/tsootr/reference/blob/main/builtin-types.md#types-the-compiler-implements); the 8-bit floats are scalars |
| B4 | `@repr(C)` had no stated rules and there was no packed layout, but GGUF/MX weight blocks are byte-exact and `Buffer.view<U>` reinterprets bytes | gpu, gpu/ops, system layer | fixed: [05 — memory layout](https://github.com/tsootr/book/blob/main/05-structs-and-variants.md#memory-layout) (`@repr(C)`, `@repr(packed)`) |

### C. SIMD

| # | Gap | Needed by | Status |
|---|---|---|---|
| C1 | No table lookup with indices from data (`shuffle` takes a constant) | json, str (UTF-8), encoding | fixed: `lookup`, `lookup32`, `lookup64`, `permute` |
| C2 | No conversion of a mask to bits, so a parser can't find the next match with integer operations | json, compress, str | fixed: `Mask.to_bits`, `Mask.from_bits` |
| C3 | No widening or narrowing, no saturating conversion | image | fixed: `widen_low/high`, `narrow`, `narrow_saturating`, `cast_saturating`, `bitcast` |
| C4 | No high-half multiply, pairwise dot products, per-lane shifts or averages | image, encoding, CPU matrix code | fixed: `mul_high`, `dot_pairs`, `dot_quads`, `shl_lanes`, `shr_lanes`, `average`, `count_ones` |
| C5 | No interleaved loads and stores for pixel channels; no way to append vector output to a `BytesBuilder` | image, encoding | fixed: `load_deinterleave2/3/4`, `store_interleave2/3/4`, `append_to` |
| C6 | `std/crypto/raw` was cited for AES and carry-less multiply but didn't exist. Without those instructions AES in software either leaks the key through the cache or is slow, and GCM (TLS 1.3) is slow | crypto, tls, hash (CRC) | fixed: [crypto/raw](https://github.com/tsootr/lang/blob/main/docs/std/crypto-raw.md), with constant-time fallbacks |
| C7 | Processors with a variable vector length (`arm64-sve`) didn't fit a fixed `N` | simd | fixed: `N` lanes always, documented |

### D. GPU

| # | Gap | Needed by | Status |
|---|---|---|---|
| D1 | `tile.load`/`tile.store` took `List<Int>` positions and shapes, and `Tensor.shape()` returned a `List`, inside kernels that can't allocate | 18, every tile kernel | fixed: `[Int; R]` positions, compile-time shapes, a rank fixed per compiled kernel ([19](https://github.com/tsootr/book/blob/main/19-gpu-programming.md#rules-and-operations)) |
| D2 | No single-element access and no gather in tile kernels, so paged attention (page table), embeddings (token ids) and batches of different lengths couldn't be written | gpu/ops `attention`, `embedding` | fixed: `t[i, j]`, `tile.load_rows` |
| D3 | No byte tensors, bit operations or bit casts on tiles, so the promised quantized `linear` (Q4, Q8, k-quants, MXFP4) couldn't be written as a tile kernel | gpu/ops `linear`, `QTensor` | fixed: `UInt8/16/32` tensors, `QTensor.blocks()`, tile bit operations, `bitcast`, `unpack4`, `scaled_dot` |
| D4 | No `sin`/`cos` (RoPE), `tanh`/`erf` (GELU), `rsqrt`, `pow`, `sigmoid` on tiles | gpu/ops `rope`, `gelu`, `silu`, `rms_norm` | fixed |
| D5 | `top_k`, `top_p`, `sample` need scans, selection or sorting and random numbers; tiles had none, so the claim that every operation is a tile kernel (and so runs on NPUs) was false. Thread kernels had no scans either | gpu/ops sampling | fixed: `cumsum`, `tile.sort`, `tile.topk`, `argmax`, `tile.random` (counter-based, in Tsootr), subgroup and group `prefix_sum`. Open: speed of sorting on Ascend (H, risk 13) |
| D6 | "Fused into one kernel" read as automatic fusion by the compiler, which isn't specified anywhere | gpu/ops speed | fixed: the docs now say the combined kernels are written by hand |
| D7 | The `webgpu` backend needs a browser build target and JavaScript glue code to reach WebGPU; only `wasm32-wasi` existed | gpu `WebGpu` | open: `wasm32-web` with compiler-generated glue ([system layer](https://github.com/tsootr/reference/blob/main/system-layer.md#per-platform), H risk 11) |
| D8 | Ascend's last compilation step runs Huawei's compiler from CANN on the user's machine | 18 `ascend` | accepted (already disclosed, H risk 8) |
| D9 | Metal kernels are generated Metal source, compiled by the operating system's Metal framework at load time | 18 `metal` | accepted: generated, never hand-written; the framework is part of the operating system |

### Other modules checked

| Module | Finding |
|---|---|
| tls, crypto, compress, image, json, wire, regex, xml, yaml, toml, html | computation on bytes; ordinary Tsootr with the tools of [chapter 18](https://github.com/tsootr/book/blob/main/18-writing-libraries.md), plus C1–C6 for speed |
| time zones, locale data, Unicode tables | embedded with `comptime.embed_file` and compile-time tables ([15](https://github.com/tsootr/book/blob/main/15-metaprogramming.md#comptime-evaluation)) |
| net, fs, http, sql drivers, redis, term, os, log sinks | ordinary Tsootr on top of the reactor and the system layer |
| sql/sqlite | no language gap (file I/O, locks and `fsync` come from `std/fs`), but a SQLite-compatible engine written in Tsootr is a large port whose file format and locking must match exactly: an effort risk, not a language gap |

## Still open

- `wasm32-web` and the generated browser glue (D7).
- Whether length parameters without arithmetic are enough for real vector libraries (B2).
- The speed of `tile.sort`/`tile.topk` on NPUs (D5).
- The system layer's memory safety rests on review and on `--sys-check` tests (H, risk 10).

## Accepted dependencies on vendor software

Nothing written by hand in another language ships with a Tsootr program or is needed to build one. At run time a program uses software that is already on the machine:

- operating-system libraries on macOS (`libSystem`, the Objective-C runtime, Metal, Security) and Windows (`kernel32`, `ntdll`, `ws2_32`, `crypt32`); on Linux, only system calls;
- GPU drivers (CUDA, HIP, Vulkan, the Ascend runtime), loaded on first use;
- the Metal framework compiling generated Metal source, and Huawei's CANN compiler finishing AscendNPU IR.

## How to keep this audit true

- Every new standard library page lists, in its design rationale, any operation it needs from the compiler that isn't documented yet.
- A new built-in (a SIMD operation, a tile operation, a `sys` function) is added to the reference first, then used.
- `tsootr audit --system` should list only modules that talk to the kernel or to drivers; a computation found there is a review failure ([system layer](https://github.com/tsootr/reference/blob/main/system-layer.md#what-stays-out-of-the-system-layer)).
