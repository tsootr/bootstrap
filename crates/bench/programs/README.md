# Programs that measure the machine code

Most compute something without reading a file, and take up to two seconds. The results are in [the design of the optimiser](../../../docs/internals/plans/optimiser.md#how-it-is-measured).

| Program | |
|---|---|
| `lexer.tsr` | counts the words in 25 MB of text, with many small calls. `lexer.rs` is the same in Rust |
| `logstat.rs` | the example [`logstat`](https://github.com/tsootr/examples/tree/main/projects/logstat) in Rust, with the same steps as the standard library of Tsootr. It gets the name of a log |
| `kernel/` | the building blocks of the package [`kernel`](https://github.com/tsootr/examples/tree/main/projects/kernel), against the same work with addresses. The results are in [their report](../../../docs/internals/plans/kernel-building-blocks.md#measured-again-after-stage-o) |
| `sums.tsr` | a loop that adds and compares |
| `waves.tsr` | a loop with floats |
| `operations.tsr` | common operations of lists, maps and texts, with the time of each. `operations.rs` is the same in Rust. The results are in [the review of the data structures](../../../docs/internals/research/data-structures.md) |

```console
$ tsootr build --release lexer.tsr
$ rustc -O -C overflow-checks=on lexer.rs
```

Run the versions in turns and take the best of at least four runs. The same loop at another address can take 15 % longer.

`profile.py` shows in which functions a program is, and what kinds of instructions run. It needs only `gdb`.
