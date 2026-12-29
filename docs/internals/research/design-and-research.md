# Design notes and research

## Feature matrix

| | C++ | Rust | Go | Swift | Zig | Hylo | **Tsootr** |
|---|---|---|---|---|---|---|---|
| Memory management | manual/RAII | RAII + borrowck | GC | ARC + value types | manual | MVS | **MVS + RAII** |
| Raw pointers in safe code | yes | no (`unsafe`) | yes (no arithmetic) | `Unsafe*` | yes | no | **no** |
| Lifetime annotations | — | yes | — | no | — | no | **no** |
| Data-race freedom | no | yes | no | yes (Swift 6) | no | yes | **yes** |
| Null safety | no | yes | no | yes | yes | yes | **yes** |
| Error handling | exceptions | `Result` + `?` | multiple returns | `throws` | error unions + `try` | — | **`fails` clause + `try`/`catch`** |
| Concurrency | threads, coroutines | async/await (colored) | goroutines | async/await + actors | (removed async) | — | **structured, colorless tasks** |
| Generics | templates | traits, monomorph | simple, GC-shape | protocols | `comptime` | generic programming | **traits, monomorph, no HKT** |
| Metaprogramming | templates, macros | macro_rules, proc-macros | `go generate` | macros | `comptime` | — | **`comptime` + typed derives** |
| Effects in signatures | no | no | no | `throws`, `async` | no | no | **capabilities (`with`)** |
| Contracts | C++26 `pre`/`post` | crates only | no | no | no | no | **reusable `contract` + `requires`/`ensures`/`invariant`** |
| Built-in testing | no | yes | yes | XCTest | yes | — | **yes + fakes + deterministic scheduler** |
| One-binary toolchain | no | cargo | go | swiftpm | zig | — | **tsootr** |
| Target domain | systems | systems | services | apps | systems | systems | **services/APIs** |

## Where Tsootr sits

Tsootr aims at the space between Go and Rust:

| | Go | **Tsootr** | Rust |
|---|---|---|---|
| Memory | GC | **RAII + value semantics, no GC** | RAII + borrow checker |
| Pointers | yes | **none** | references + raw pointers |
| Lifetimes in code | — | **never** | sometimes |
| Concurrency | goroutines (unstructured) | **structured tasks, colorless** | async/await (colored) |
| Data races | possible | **impossible (compile-time)** | impossible |
| Null | `nil` | **`Option<T>` + `?.`/`??`, no unwrap** | `Option<T>` |
| Errors | `(T, error)` | **`fails E` clause + `try`** | `Result<T,E>` + `?` |
| Test seams | interfaces + mocks | **capabilities (`with`) built into the language** | traits + mocks |

- **Compared with Go**, Tsootr gives up the GC, `nil`, data races and unstructured goroutines. It gains sum types, exhaustive matching, generics with traits, deterministic memory and testable effects. Tsootr keeps Go's best traits: one tool, fast builds, colorless concurrency, simple modules and MVS dependency resolution.
- **Compared with Rust**, Tsootr gives up first-class references (and with them lifetimes), async/await, `unsafe`, macros and systems-level control. It keeps traits, sum types, RAII, `Send` and data-race freedom. You can occasionally express less, but you never fight a borrow checker over lifetimes.
- **Compared with Swift**, Tsootr has no classes, no ARC on every object and no reference types except the explicit `Rc`/`Arc`. Its concurrency is structured and colorless instead of async/await plus actors.
- **Compared with Hylo**, Tsootr borrows the memory model and targets a different domain: services instead of systems. It adds a runtime with tasks, capabilities and a web standard library.

## History: the previous draft

The previous attempt (`tsootr-old/lang/lang/`) was a C-flavoured *systems* language. This draft is a full rewrite. Summary:

| Previous draft | This draft | Why |
|---|---|---|
| C syntax (`int x = 1;`) | `val x = 1` / `mut x = 1`, `fn f(x: Int) -> Int` | Unambiguous grammar that is easy for tools and LLMs; types read left to right |
| Raw pointers, `malloc`, `alloc()` | No pointers at all | Safety; the target is web services, not systems code |
| Copy by default (deep), explicit `move()` | Implicit move on last use, explicit `.copy()` | Moves are free and silent, copies are visible. A call-site sigil (`f(~x)`) was considered and rejected ([06](https://github.com/tsootr/book/blob/main/06-memory.md#design-rationale)) |
| `ref<T>` with multiple mutable aliases | Second-class borrows + law of exclusivity | The old model was unsound (data races, iterator invalidation) |
| `arc<T>` that allows racy mutation | `Arc<T>` is read-only; mutation needs `Mutex`/`Atomic` | Data-race freedom enforced at compile time |
| Constructors `T(...)` / destructors `~T()` | Struct literals + `new` by convention; `impl Drop` | One way to build a value; RAII stays |
| Single inheritance + `override` | Composition + traits only | Simpler, no fragile base classes |
| `result<T,E>{.is_error=…}` | `-> T fails E`, `try`, `catch`, `fail` | Ergonomic, still explicit |
| `extern "C" printf` for I/O | `println` in the prelude, `std/io` | DX |
| `taskgroup { spawn [x] {…}; }` | `scope { spawn { … } }`, automatic capture | Same structured idea, less ceremony, plus cancellation |
| Built-in tensors | Removed (left to a library) | Out of scope for a web language |
| `#[test]` functions | `test "name" { }` blocks + capabilities for fakes | Testing is a first-class workflow |
| `defer` | **Kept** | Useful for ad-hoc cleanup that doesn't justify a type |

## Prior art behind each decision

| Decision | Inspired by |
|---|---|
| Mutable value semantics, parameter conventions (default/`mut`/`own`), second-class references, projections/`subscript` | Hylo (formerly Val, which calls them `inout`/`sink`), Swift ownership (`borrowing`/`consuming`/`inout`); the names `mut`/`own` follow Mojo (`mut`, `owned`) |
| Law of exclusivity | Swift (SE-0176) |
| Implicit move on last use | Swift, Hylo, Mojo |
| COW collections | Swift |
| Arenas + generational IDs instead of graphs of references | Rust ECS practice, Vale generational references |
| Structured concurrency | Trio nurseries, Kotlin coroutines, Java `StructuredTaskScope`, Swift task groups |
| Colorless stackful tasks | Go goroutines, Java virtual threads (Loom) |
| Data-race freedom through capture analysis | Rust scoped threads, Swift 6 strict concurrency, Pony |
| Prefix `try`, `errdefer`, `comptime` | Zig |
| `fails` clause, checked errors with marked call sites, error polymorphism | Midori (Duffy), Swift typed throws (SE-0413), Nim `raises`; lessons from Java checked exceptions (Hejlsberg) |
| Optional chaining `?.`/`??`, `guard`, leading-dot enum literals, escaping/non-escaping closures | Swift |
| Capabilities with `with`/`using` | Koka/Effekt algebraic effects, Scala 3 context parameters, OCaml 5 effects, object-capability security |
| The name of a trait as a type (`List<Shape>`), with no word such as `dyn`; no `impl` for a trait | Java, C#, Go and Kotlin interfaces. Rust (`dyn`) and Swift (`any`) added a word to show the cost and to tell the type from the bound; Tsootr gives up the first and keeps the second through `<T: Shape>` ([09](https://github.com/tsootr/book/blob/main/09-traits-and-generics.md#design-rationale)) |
| `val` / `mut` bindings | Kotlin/Scala `val`, Rust `mut`. Implicit declaration on first assignment was rejected after CoffeeScript's experience |
| `is` pattern tests | C#, Kotlin |
| Closures with `fn` and a short `=>` form | Go `func` literals, PHP `fn() =>`, C#/JavaScript arrow functions |
| Mandatory `;`, block tail value, whitespace-insensitive grammar | Rust, C, Java |
| Exhaustive `match`, sum types, traits, coherence | ML family, Rust |
| Angle-bracket generics with a lookahead rule instead of a turbofish | C#, Java, TypeScript, Swift |
| Directory = module, MVS versioning, no install scripts | Go |
| Private fields by default with `pub` per field; `@open` for data-only structs | Rust (private by default, `pub` per field); public by default (Kotlin) and all-public structs (C) were rejected because a forgotten `priv` leaks silently ([10](https://github.com/tsootr/book/blob/main/10-modules-and-packages.md#design-rationale)) |
| Tests in the same file, doc tests | Rust, Zig, Python doctest |
| Deterministic concurrency testing | FoundationDB simulation testing, Loom (Rust), TigerBeetle VOPR |
| Reusable contracts, clause-level blame | Eiffel, Ada 2012/SPARK, Dafny `predicate`, Racket contracts, D |
| Template literals for SQL/HTML safety | JavaScript tagged templates, Scala string interpolators |
| HTML templates checked at compile time, components as functions, `:for`/`:if` attributes, escaping by position | Phoenix HEEx (components, slots, `:for`/`:if`), templ (Go) and Askama (Rust) (compile-time templates), Go `html/template` (contextual autoescaping), JSX (markup as expressions); builder DSLs such as Maud were rejected because the markup no longer looks like HTML |
| Logging pipeline of processors, formatters and sinks | Monolog (PHP) handlers, formatters and processors; its handler "bubbling" was replaced by independent per-sink levels and filters |
| Exact `Decimal` with explicit rounding modes, no `/` operator, `allocate` | General Decimal Arithmetic specification (Cowlishaw), IEEE 754-2008 decimal types, Java `BigDecimal`, Python `decimal`, C# `decimal`; `allocate` follows Martin Fowler's Money pattern |
| Doc tests: page-level compilation, hidden lines, `no_run`/`compile_fail` markers, output checks | rustdoc tests (hidden `#` lines, `no_run`, `compile_fail`), Python's doctest, Go's `Example` functions with `// Output:` comments, mdBook |
| Portable vector type `Simd<T, N>`, function multiversioning | Rust `std::simd`, C# `Vector<T>`, Zig `@Vector`, Highway (Google); GCC/Clang `target_clones` |
| Length parameters (`comptime N: Int`) limited to array-like lengths | Rust const generics (`const N: usize`), Zig `comptime` parameters; deliberately not full dependent types |
| System layer: restricted std-only code with addresses, built-ins instead of assembly, drivers loaded at run time | Go's runtime and `syscall` package (written in Go, raw system calls on Linux, libSystem on macOS), Zig's freestanding standard library, Rust's `core::arch` intrinsics and `libloading`; the confinement to std follows Go's `internal/` packages and Hylo's plan for a small trusted core |
| System code in packages: a permission in the project file, marks on blocks and functions, few marked lines | C# (`AllowUnsafeBlocks` and `unsafe`), Rust (`unsafe` blocks, and [RFC 2585](https://github.com/rust-lang/rfcs/blob/master/text/2585-unsafe-block-in-unsafe-fn.md)), the kernel [Asterinas](https://arxiv.org/abs/2506.03876) (14 % of its code can break memory safety; Tock 44 %, Theseus 62 %, RedLeaf 66 %) |
| Libraries in the language itself, safe low-level features instead of `unsafe` | Go's pure-Go standard library (crypto, compression), Rust's experience that `unsafe` blocks concentrate memory bugs; constant-time helpers follow the `subtle` crate (Rust) |
| GPU kernels as a subset of the language, compiled per vendor; portable matrix tiles | Mojo/MAX (MLIR, one source for NVIDIA, AMD, Apple), CubeCL (Rust), Triton (tile programming), Julia KernelAbstractions.jl, Slang (Khronos); uniformity analysis from WGSL |
| Tile kernels (`@tile_kernel`) running on GPUs and NPUs | Triton's block-level programming model and its Ascend backend through AscendNPU IR (Huawei); Pallas (JAX) for TPUs |
| GPU as a capability with a checking CPU implementation | CUDA's compute-sanitizer and racecheck, done as an ordinary test device |
| Comparing old and new behaviour (`tsootr equiv`), two implementations of a trait (`expect_equivalent`) | differential testing; model-based property testing (QuickCheck and its descendants); representation independence in type theory ([below](#research-homotopy-type-theory-december-2026)) |
| Machine-readable diagnostics, `explain` | Rust (`--error-format=json`, `rustc --explain`), Elm error messages |
| Language designed with AI agents in mind | NanoLang (2026), Armin Ronacher's "A language for agents" (2026), Mark Seemann on languages for AI (2026) |

## Research: GPU compute (December 2026)

The question: should Tsootr support GPUs, mainly for LLM inference, on every major GPU family rather than only NVIDIA, and is an OpenCL-like layer the way to do it? Findings, from sources listed at the end of this section:

| Option | NVIDIA | AMD | Apple | Intel | Mobile / browser | Matrix units (tensor cores) | Verdict |
|---|---|---|---|---|---|---|---|
| **OpenCL** | yes, but slower than CUDA on the same card and behind on features | yes (ROCm, Mesa Rusticl) | deprecated by Apple since 2018; only community Mesa drivers on Asahi Linux | yes (NEO, Rusticl) | partly | no portable access | **rejected**: no Apple, no matrix units, no role in today's ML stack |
| **SYCL / oneAPI** | AdaptiveCpp only; Intel's DPC++ plugins for NVIDIA and AMD are no longer downloadable (llama.cpp dropped them in Feb 2026) | same | no | yes | no | through vendor extensions | rejected: effectively Intel-only plus one community implementation |
| **CUDA / HIP** | native, fastest | HIP native | no | no | no | full | needed for top speed, but each covers one vendor |
| **Metal** | no | no | native | no | iOS | simdgroup matrices | needed for Apple |
| **Vulkan compute (SPIR-V)** | about 36 % slower than CUDA on prompt processing, 10 % on generation (llama.cpp) | often *faster* than ROCm on token generation, slower on prompt processing | via a translation layer (MoltenVK) | yes, main path | Android, Qualcomm, Arm | `VK_KHR_cooperative_matrix`, NVIDIA `coopmat2`; varies by driver | the best portable layer; driver quality varies |
| **WebGPU (WGSL)** | yes | yes | yes | yes | browsers | subgroup matrices experimental, fp16 only | for browser and edge, not top server speed |
| **Single-source compiler** (kernels in the host language, compiled per vendor) | native code | native code | native code | via SPIR-V | via SPIR-V / WGSL | each vendor's own instructions | **chosen**: the approach of Mojo/MAX (NVIDIA, AMD, Apple from one source), CubeCL (CUDA, HIP, Metal, Vulkan, WebGPU, CPU) and Triton (NVIDIA, AMD, Intel out of tree) |

**Decision.** Tsootr kernels are a subset of Tsootr, compiled by the Tsootr compiler to PTX (NVIDIA), AMDGPU code (AMD), Metal (Apple), SPIR-V for Vulkan (Intel, Qualcomm, mobile, and the fallback for all) and WGSL (WebGPU), with portable 16×16 matrix tiles mapped to each vendor's matrix units ([19](https://github.com/tsootr/book/blob/main/19-gpu-programming.md)). The standard library provides the runtime ([std/gpu](https://github.com/tsootr/lang/blob/main/docs/std/gpu.md)) and the operations of LLM inference ([std/gpu/ops](https://github.com/tsootr/lang/blob/main/docs/std/gpu-ops.md)); inference engines, model loaders, tokenizers and training are left to packages.

**Why not "only Vulkan".** It would be far less compiler work, and on AMD it is already competitive. But on NVIDIA, the most common inference hardware, it loses 10–36 %, matrix units are reachable only through extensions whose support differs by driver, and Apple needs a translation layer. Vulkan stays as the portable target and the only one for Intel and mobile GPUs.

**Sources (consulted December 2026):**
- OpenCL overview and conformance: <https://en.wikipedia.org/wiki/Open_Computing_Language>
- OpenCL 3.1 conformance of Mesa Rusticl on Apple silicon (Asahi Linux): <https://media.patentllm.org/news/hardware/opencl-3-1-on-apple-silicon-mesa-26-2-rc1-amd-ai-local-serve-20260715>
- OpenCL on NVIDIA compared with CUDA: <https://netcl.de/faq>
- llama.cpp SYCL backend, removal of NVIDIA/AMD support: <https://sources.debian.org/src/llama.cpp/8064%2Bdfsg-2/docs/backend/SYCL.md>
- AdaptiveCpp at IWOCL 2026: <https://www.iwocl.org/wp-content/uploads/IWOCL-2026-Alpay-AdaptiveCpp.pdf>
- Vulkan for machine learning in llama.cpp (FOSDEM 2026): <https://philpax.me/notes/talks/other-people/fosdem-2026/vulkan-api-for-machine-learning-competing-with-cuda-and-rocm-in-llamacpp/>
- CUDA vs Vulkan in llama.cpp: <https://llmrequirements.com/cuda-vs-vulkan-llama-cpp>
- ROCm vs Vulkan on RDNA4 and Strix Halo: <https://runaihome.com/blog/rdna4-vulkan-vs-rocm-local-llm-benchmark-2026/>, <https://www.soothill.io/blog/2026/08/03/llamacpp-vulkan-vs-rocm-strix-halo/>
- Cooperative matrix in llama.cpp's Vulkan backend: <https://github.com/ggml-org/llama.cpp/pull/10597>; NVIDIA `coopmat2` (Vulkanised 2025): <https://www.vulkan.org/user/pages/09.events/vulkanised-2025/T47-Jeff-Bolz-NVIDIA.pdf>
- Intel Arc and the Vulkan matrix path: <https://jonathanmann.tech/blog/intel-arc-b70-llama-cpp-benchmarks/>
- WebGPU LLM inference and subgroup matrices: <https://arxiv.org/html/2605.20706v1>, <https://arxiv.org/html/2610.17321>; wgpu features: <https://docs.rs/wgpu/latest/wgpu/struct.Features.html>
- Mojo/MAX on Apple silicon GPUs: <https://forum.modular.com/t/max-models-can-now-run-on-apple-silicon-gpus/3283>, <https://max.modular.com/releases/v26.5/>
- CubeCL: <https://github.com/tracel-ai/cubecl>; Burn 0.20: <https://burn.dev/blog/release-0.20.0/>
- Triton backends: <https://en.wikipedia.org/wiki/Triton_(programming_language)>; vLLM's Triton attention backend: <https://github.com/vllm-project/vllm-project.github.io/blob/main/_posts/2026-03-04-vllm-triton-backend-deep-dive.md>
- Slang under Khronos: <https://shader-slang.org/>, 2026 shader ecosystem survey: <https://www.khronos.org/blog/shader-ecosystem-survey-results-2026>

### Chinese accelerators

Follow-up question: does the design support Chinese accelerators such as Huawei's Ascend family, and can they be added easily? Findings (December 2026):

| Vendor | Chip family | Kind | Vendor software | Vulkan | Reach from Tsootr |
|---|---|---|---|---|---|
| Huawei | Ascend (Atlas A2, A3, Ascend 950) | NPU: per core, one scalar program driving a 16×16×16 matrix unit ("Cube") and a vector unit, with explicit copies to on-chip memory | CANN, Ascend C; Triton runs on it (triton-ascend) through AscendNPU IR, an MLIR dialect open-sourced under Apache 2.0 (reported Aug 2026), then the `bishengir-compile` compiler; llama.cpp has a CANN backend | no | **`ascend` target, tile kernels only** |
| Moore Threads | MTT S80, S4000 | GPU (threads) | MUSA, CUDA-like; llama.cpp has a MUSA backend | Vulkan 1.3 on the S80 since Dec 2025; compute quality unverified | `vulkan` target; native MUSA target an open question |
| Hygon | DCU | GPU (threads) | described as CUDA-like with low migration cost; reported as derived from HIP/ROCm (unverified) | not found | possibly `rocm` with a Hygon architecture, to verify |
| MetaX | MXC series | GPU (threads) | MXMACA, compatible with CUDA at source level (92.9 % of 4,490 CUDA projects ran directly, vendor figure) | not found | open question: needs a native target |
| Biren | BR100 series | GPU (threads) | BIRENSUPA, CUDA-compatible strategy | not found | open question |
| Cambricon, Enflame | MLU; DSA chips | NPU-style | BANG; Enflame's own stack (no CUDA compatibility) | no | feasible with tile kernels if the vendor publishes a compiler entry point |

**Answer.** Ascend was not supported by the first design, and couldn't be added as a mere target, because thread kernels (`@kernel`, one thread per element) don't match its cores. What matches is *tile-level* programming, which is why Triton runs on Ascend. Decision: Tsootr gets a second kernel style, **tile kernels** (`@tile_kernel`), which run on GPUs and NPUs; `std/gpu/ops` is written with them; and an **`ascend` target** emits AscendNPU IR, finished on the target machine by the compiler of the installed CANN software ([19](https://github.com/tsootr/book/blob/main/19-gpu-programming.md#tile-kernels)). GPUs with threads from Chinese vendors are reached through Vulkan where drivers exist; native targets for MUSA, MACA and similar stacks remain open, because their CUDA compatibility is at source level while Tsootr's `cuda` target produces machine-level code (PTX).

**Sources (consulted December 2026):**
- triton-ascend: <https://github.com/triton-lang/triton-ascend>, <https://gitcode.com/Ascend/triton-ascend>, its compiler pipeline: <https://gitcode.com/Ascend/triton-ascend/blob/master/ascend/backend/compiler.py>
- AscendNPU IR open-sourced: <https://www.opensourceforu.com/2026/08/huawei-ascendnpu-ir-triton-ascend/>; repository: <https://github.com/Ascend/AscendNPU-IR/wiki>
- Compiling AscendNPU IR with `bishengir-compile` (Huawei CANN docs): <https://www.hiascend.com/document/detail/en/canncommercial/latest/opdevg/AscendNPUIR/ir_003.html>
- Huawei at the LLVM developers' meeting 2026 (BiSheng not yet open source at the time): <https://www.llvm.org/devmtg/2026-04/slides/tutorial/tutorial_tarasov.pdf>
- Ascend Cube and Vector units: <https://clarigital.com/ai-atlas/ai-chips/huawei-ascend>
- llama.cpp CANN backend: <https://sources.debian.org/src/llama.cpp/8064%2Bdfsg-1/docs/backend/CANN.md>
- Moore Threads Vulkan drivers: <https://vgtimes.com/tech-and-hardware/143208-chinese-moore-threads-gpus-gain-vulkan-support-but-power-consumption-issues-linger.html>; MUSA in llama.cpp: <https://news.aibase.com/news/20327>; MUSA stack: <https://baike.baidu.com/en/item/MUSA%20Software%20Stack/2588968>
- China's GPU ecosystem (MetaX, Hygon, Biren, Enflame): <https://cnbizinsight.com/chinas-gpu-ecosystem-in-2026-beyond-nvidia-who-are-the-real-players/>, <https://en.wikipedia.org/wiki/MetaX>, <https://eu.36kr.com/en/p/3938606049967236>

## Research: homotopy type theory (December 2026)

Homotopy type theory (HoTT) is a foundation for mathematics and proof assistants in which an equality between two things is itself an object, like a path between two points. Its central principle, *univalence*, says that equivalent types can be treated as equal, so what is proven for one holds for the other. We looked at whether it could help a language used with AI assistants without making it more complex.

**Conclusion:** not as part of the type system. One idea is worth having as a tool: *equivalence is something you state and check*.

| Idea | Decision |
|---|---|
| two programs connected by a path | adopted as a test: `tsootr equiv` compares two versions of a function |
| representation independence: implementations related by a correspondence are interchangeable (Angiuli et al.) | adopted as a test: `expect_equivalent`. Pairing generated ids by order of appearance is a small case of such a correspondence |
| univalence, and moving code automatically between equivalent types | rejected: it needs dependent types and proofs, and it would insert conversions the reader can't see, against the rule that costs and conversions are explicit |
| quotient types (a type with its own notion of equality) | rejected as a type feature: a hand-written `Eq` with a matching `Hash` covers the practical cases |
| repairing proofs when a type changes (Ringer et al.) | not applicable: Tsootr programs carry no proofs |
| patches as paths (Angiuli et al.) | rejected: a model of version control, for which we found no production tool. Schema changes are covered by `tsootr wire check` |

**Why it matters now.** In a 2026 study of six models, 19–35 % of refactorings written by language models changed what the code did, and existing test suites missed about 21 % of those (Dristi and Dwyer). The models tested, GPT-4o among them, are not the latest, so current ones may do better.

**What we don't claim.** Both features are forms of differential testing, which is older than HoTT and doesn't depend on it. HoTT helped to frame the question; it doesn't provide a guarantee here. We found no evidence of HoTT itself being used in AI code generation.

## Research: formal verification (December 2026)

A tool can ask two questions about a program, beyond the tests that people write: "can this go wrong?" and "is this always right?". The second one is *formal verification*: it proves that the contracts hold for every input. We sketched what a tool for both would look like; the full sketch is on its own page: [formal verification](formal-verification-research.md). This is research only, with no plan to add it.

**Conclusion:** it fits Tsootr unusually well. Exclusivity removes aliasing, which is the main difficulty for verifiers of other languages, and contracts already are a specification language with the right restrictions. But looking for failures comes first: it needs no annotations and no change to the language, and every finding is an input that shows the mistake. Proofs are for the places where a guarantee is worth its cost. Both would be separate tools that use the existing contracts, not a change to the type system.

| Idea | Decision, if it were added |
|---|---|
| looking for panics and broken contracts up to a limit, first with random inputs, then with a solver | adopted, and first |
| proving "no panics" and "contracts hold", one function at a time, with an SMT solver | adopted, as the second step |
| loop invariants, `decreases`, ghost code, lemmas, `ensures err:` | adopted, as contextual words in specification positions |
| dependent types, a proof assistant as the user's tool, refinement types in signatures | rejected |

**The evidence on AI tools:** models produce verified programs far more often in Dafny (82 % of tasks) than in Verus (44 %) or Lean (27 %) (vericoding benchmark, 2025), which favours automatic proof in the program's own syntax. About 9 % of passing specifications were too weak, so specifications still need review and testing.

## Research references

- Hylo language: <https://hylo-lang.org>, source: <https://github.com/hylo-lang/hylo>
- Dimitri Racordon et al., *Implementation Strategies for Mutable Value Semantics*, Journal of Object Technology, 2022.
- Swift Evolution SE-0176 *Enforce Exclusive Access to Memory*; SE-0377 *borrowing and consuming parameter ownership modifiers*.
- Vale generational references: <https://vale.dev/blog/generational-references>, regions: <https://vale.dev/blog/zero-cost-borrowing-regions-overview>
- Armin Ronacher, *The Problem with Implicit Scoping in CoffeeScript* (2011): <https://lucumr.pocoo.org/2011/12/22/implicit-scoping-in-coffeescript>
- *CoffeeScript's Scoping is Madness* (2013): <https://donatstudios.com/CoffeeScript-Madness>
- Go issue 21114, on why `vet -shadow` is not on by default: <https://golang.org/issue/21114>
- Joe Duffy, *The Error Model* (2016): <https://joeduffyblog.com/2016/02/07/the-error-model/>
- Anders Hejlsberg, *The Trouble with Checked Exceptions* (2003): <https://www.artima.com/articles/the-trouble-with-checked-exceptions>
- Swift Evolution SE-0413 *Typed throws*: <https://github.com/apple/swift-evolution/blob/main/proposals/0413-typed-throws.md>
- Nim manual, effect system (`raises`): <https://nim-docs.readthedocs.io/en/latest/manual/effect_system/>
- Nathaniel J. Smith, *Notes on structured concurrency, or: Go statement considered harmful* (2018).
- Bob Nystrom, *What Color is Your Function?* (2015).
- Daan Leijen, *Koka: Programming with Row-polymorphic Effect Types* (2014).
- Armin Ronacher, *A language for agents* (Feb 2026): <https://lucumr.pocoo.org/2026/2/9/a-language-for-agents.md>
- Simon Willison on NanoLang (Jan 2026): <https://simonwillison.net/2026/Jan/19/nanolang/>
- Mark Seemann, *Which programming language is best suited for LLM-based generation?* (Mar 2026): <https://blog.ploeh.dk/2026/03/30/programming-languages-for-ai/>
- S. B. Dristi, M. B. Dwyer, *A Differential Fuzzing-Based Evaluation of Functional Equivalence in LLM-Generated Code Refactorings* (2026): <https://arxiv.org/abs/2602.15761>
- C. Angiuli, E. Cavallo, A. Mörtberg, M. Zeuner, *Internalizing Representation Independence with Univalence* (2020): <https://arxiv.org/abs/2009.05547>
- T. Ringer et al., *Proof Repair across Type Equivalences* (2021): <https://arxiv.org/abs/2010.00774>
- C. Angiuli, E. Morehouse, D. R. Licata, R. Harper, *Homotopical Patch Theory* (2016): <https://www.cs.cmu.edu/~rwh/papers/htpt/jfp.pdf>
- Formal verification: the sources are listed on the [research page](formal-verification-research.md#references).
- *Anka: A Domain-Specific Language for Reliable LLM Code Generation* (arXiv 2512.23214): <https://arxiv.org/abs/2512.23214v1>

## Known risks and open questions

1. **Expressiveness of second-class borrows.** Some patterns (borrowing parsers, zero-copy views stored in structs) need owned slices or indices instead. COW `Str`/`Bytes` slices mitigate this. Before committing, the design needs validation on real service code (an HTTP parser, an ORM, a template engine).
2. **Capability ergonomics.** Long `with` lists could become noisy. A possible mitigation is capability aliases (`capability App = Db + Cache + Log`).
3. **Stackful tasks and interop.** Calling C on small task stacks needs stack switching or the blocking pool; the system layer switches to the worker's stack around every foreign call ([system layer](https://github.com/tsootr/reference/blob/main/system-layer.md#calling-functions-of-the-operating-system-and-of-drivers)). Callbacks from C into Tsootr exist only in the system layer (`@extern_callback`); user interop packages still have none in v1.
4. **Compile times with monomorphisation.** The debug-build dictionary-passing fallback needs prototyping.
5. **Panic-as-unwinding** costs binary size and complicates codegen. The alternative is abort plus process-level supervision, but per-request panic isolation is a strong selling point for services.
6. **GPU data races.** Kernels are race-free by proof only for common write patterns; other writes are checked by `CpuGpu` in tests ([19](https://github.com/tsootr/book/blob/main/19-gpu-programming.md#races-between-gpu-threads)). A stronger static analysis (or a restricted tile-level kernel style) may close the gap.
7. **Size of the GPU compiler work.** Six code generators (PTX, AMDGPU, Metal, SPIR-V, WGSL, AscendNPU IR), two kernel styles, matrix-tile lowering per vendor and per-backend tuning are a large, ongoing effort; Vulkan driver quality varies. A staged plan (SPIR-V and Metal first, then PTX and AMDGPU) reduces the risk.
8. **Ascend and Chinese GPUs.** The `ascend` target depends on Huawei's `bishengir-compile` for the last step, whose open-source status is unclear; Vulkan compute on Moore Threads GPUs and HIP compatibility of Hygon DCUs are unverified; native targets for MUSA, MACA and BIRENSUPA would need machine-level documentation from the vendors ([design and research](#chinese-accelerators)).
9. **Multi-GPU and training.** Splitting a model across GPUs (collective operations) and training (gradients) are out of the standard library for now.
10. **The system layer's safety rests on review.** The runtime and the driver bindings use addresses and unchecked memory access ([system layer](https://github.com/tsootr/reference/blob/main/system-layer.md)). They are confined to the standard library and tested with `--sys-check`, but a bug there can corrupt memory. Keeping that layer small is an ongoing discipline.
11. **Browser target.** The `webgpu` backend needs a `wasm32-web` target whose JavaScript glue the compiler generates ([system layer](https://github.com/tsootr/reference/blob/main/system-layer.md#per-platform)). Its design (which browser functions are exposed, how tasks map onto the browser's event loop) is open.
12. **Length parameters.** Allowing `comptime N: Int` on generics ([09](https://github.com/tsootr/book/blob/main/09-traits-and-generics.md#length-parameters)) adds a feature the generics chapter otherwise avoids. It is limited to lengths, with no arithmetic on them in types, so error messages stay readable; whether that limit holds for real vector libraries needs prototyping.
13. **Ascend sampling and sorting.** `tile.sort` and `tile.topk` on NPUs map onto the vector unit's sort instructions; their speed for vocabularies of 150 000 tokens is unverified ([19](https://github.com/tsootr/book/blob/main/19-gpu-programming.md#rules-and-operations)).
14. **Name.** "Tsootr" is a working name.

## Suggested next steps

1. Write a **small prototype interpreter** of the core (values, conventions, `match`, `fails`) to test the ergonomics of the memory model.
2. Port **three realistic programs**: a CRUD API, a concurrent crawler and a CLI tool. Keep a log of every place where the model hurts.
3. Freeze the [grammar](https://github.com/tsootr/reference/blob/main/grammar.md) and build the parser plus `tsootr fmt` first. With them, examples in these docs can be checked by machine.
4. Implement the ownership/exclusivity checker on a typed IR before writing any backend.
