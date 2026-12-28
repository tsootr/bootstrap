//! Programs without an operating system on a whole computer, which QEMU
//! emulates. They write to the serial port and end the emulator.
//!
//! `boot/boot.S` starts them. `bare.rs` has the tests that need no computer.
//! A normal run boots a few times. `TSOOTR_BOOTS=1000` does it more often.

use base::assert_snapshot;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

mod image;

/// A package, and which of its programs boots: `debug` or `release`.
struct Dir(PathBuf, &'static str);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const MANIFEST: &str = "[package]\nname = \"app\"\nversion = \"1.0.0\"\nedition = \"2026\"\n\
                        [system]\ncode = true\n[build]\ntargets = [\"none-x64\"]\n";

/// The highest 2 GiB, where a kernel often is.
const HIGH: &str = "[image]\naddress = \"0xffffffff80200000\"\nload_address = \"0x200000\"\n";

fn sources() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/boot")
}

/// Runs a tool that has to succeed.
fn run(c: &mut Command) {
    let name = c.get_program().to_string_lossy().to_string();
    let out = c.output();
    let out = out.unwrap_or_else(|e| panic!("this test needs `{name}`: {e}"));
    let text = [out.stdout, out.stderr].concat();
    assert!(
        out.status.success(),
        "{c:?}\n{}",
        String::from_utf8_lossy(&text)
    );
}

/// Copies a package, without what was built.
fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let to = to.join(e.file_name());
        match e.file_type().unwrap().is_dir() {
            true if e.file_name() == "target" => {}
            true => copy(&e.path(), &to),
            false => drop(std::fs::copy(e.path(), to).unwrap()),
        }
    }
}

/// How the program starts.
#[derive(Clone, Copy)]
enum Start {
    With(u32),
    /// With a trap after every instruction.
    Traps,
}

impl Dir {
    /// Builds a program of `tests/boot`, with these lines in its manifest.
    fn new(name: &str, program: &str, image: &str) -> Dir {
        Dir::build(name, program, image, "debug")
    }

    fn build(name: &str, program: &str, image: &str, mode: &'static str) -> Dir {
        let id = std::process::id();
        let dir = std::env::temp_dir().join(format!("tsootr-boot-{name}-{id}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        let d = Dir(dir.canonicalize().unwrap(), mode);
        let mut manifest = MANIFEST.to_string();
        if ["flows.tsr", "pages.tsr", "whole.tsr", "speed.tsr"].contains(&program) {
            copy(
                &base::folders::repo().join("examples/projects/kernel"),
                &d.0.join("kernel"),
            );
            manifest = manifest.replace("code = true\n", "code = true\nallow = [\"kernel\"]\n");
            manifest += "[dependencies]\nkernel = { path = \"kernel\" }\n";
        }
        std::fs::write(d.0.join("tsootr.toml"), manifest + image).unwrap();
        for (from, to) in [(program, "main.tsr"), ("serial.tsr", "serial.tsr")] {
            std::fs::copy(sources().join(from), d.0.join("src").join(to)).unwrap();
        }
        run(Command::new(env!("CARGO_BIN_EXE_tsootr"))
            .arg("build")
            .args((mode == "release").then_some("--release"))
            .current_dir(&d.0));
        d
    }

    /// The file for the emulator: the loader with the program in it.
    fn loader(&self, start: Start) -> PathBuf {
        let program = self.0.join(format!("target/none-x64/{}/app", self.1));
        let all = image::segments(&program);
        let from = all.iter().map(|s| s.load_address).min().unwrap();
        let end = all.iter().map(|s| s.load_address + s.size).max().unwrap();
        let mut bytes = Vec::new();
        for s in all.iter().filter(|s| !s.bytes.is_empty()) {
            let at = (s.load_address - from) as usize;
            bytes.resize(bytes.len().max(at + s.bytes.len()), 0);
            bytes[at..at + s.bytes.len()].copy_from_slice(&s.bytes);
        }
        let (name, start, traps) = match start {
            Start::With(n) => (format!("start-{n}"), n, 0),
            Start::Traps => ("traps".to_string(), 0, 1),
        };
        let dir = self.0.join(name);
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("image.bin"), &bytes).unwrap();
        let numbers = [
            ("IMAGE_AT", from),
            ("IMAGE_SIZE", bytes.len() as u64),
            ("ZERO_SIZE", end - from - bytes.len() as u64),
            ("ENTRY", image::entry(&program)),
            ("START", u64::from(start)),
            ("TRAPS", traps),
        ];
        let mut assembler = Command::new("as");
        assembler.arg("--32").current_dir(&dir);
        for (name, n) in numbers {
            assembler.args(["--defsym", &format!("{name}={n:#x}")]);
        }
        run(assembler
            .args(["-o", "boot.o"])
            .arg(sources().join("boot.S")));
        let mut linker = Command::new("ld");
        linker.args([
            "-m",
            "elf_i386",
            "-Ttext=0x4000000",
            "-o",
            "boot.elf",
            "boot.o",
        ]);
        run(linker.current_dir(&dir));
        dir.join("boot.elf")
    }

    /// The same, together with the folder that it is in.
    fn loaded(self, start: Start) -> (Dir, PathBuf) {
        let loader = self.loader(start);
        (self, loader)
    }

    /// Boots the program once, and gives what it wrote.
    fn boot(&self, start: Start) -> String {
        boot(&self.loader(start), 0)
    }
}

/// Starts the emulator with a loader. `number` is another one for each that
/// runs at the same time.
fn boot(loader: &Path, number: u32) -> String {
    // The same on every computer: no hardware runs the instructions.
    boot_with(&["-accel", "tcg"], loader, number)
}

fn boot_with(how: &[&str], loader: &Path, number: u32) -> String {
    const LONGEST: Duration = Duration::from_secs(120);
    let to = loader.with_extension(number.to_string());
    let mut c = Command::new("qemu-system-x86_64");
    c.args(how)
        .args(["-nodefaults", "-display", "none", "-no-reboot"]);
    c.args(["-device", "isa-debug-exit,iobase=0xf4,iosize=4"]);
    c.args(["-serial", "stdio", "-kernel"]).arg(loader);
    c.stdin(Stdio::null()).stdout(File::create(&to).unwrap());
    let started = Instant::now();
    let mut emulator = c.spawn().unwrap_or_else(|e| {
        panic!("this test needs `qemu-system-x86_64` (package `qemu-system-x86`): {e}")
    });
    let end = loop {
        if let Some(status) = emulator.try_wait().unwrap() {
            break status.to_string();
        }
        if started.elapsed() > LONGEST {
            emulator.kill().unwrap();
            emulator.wait().unwrap();
            break "it doesn't end".to_string();
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let text = String::from_utf8_lossy(&std::fs::read(&to).unwrap()).to_string();
    format!("{text}{end}\n")
}

/// Without the address that was interrupted, which every change of the
/// compiler moves.
fn without_address(text: &str) -> String {
    let lines = text
        .lines()
        .map(|l| match l.split_once("interrupted at 0x") {
            Some((before, _)) => format!("{before}interrupted at 0x…\n"),
            None => format!("{l}\n"),
        });
    lines.collect()
}

/// 2,000 interrupts of the timer during a computation, and a page fault that
/// is reported or skipped, at both ends of the address space.
#[test]
fn interrupts() {
    let [low, high] = [("low", ""), ("high", HIGH)].map(|(name, image)| {
        let d = Dir::new(name, "interrupts.tsr", image);
        std::thread::scope(|s| {
            let runs = [0, 1, 2].map(|n| {
                let d = &d;
                s.spawn(move || format!("== {n}\n{}", d.boot(Start::With(n))))
            });
            runs.map(|r| r.join().unwrap()).concat()
        })
    });
    assert!(low.contains("interrupted at 0x10"), "{low}");
    assert!(high.contains("interrupted at 0xffffffff80"), "{high}");
    let low = without_address(&low);
    assert_eq!(low, without_address(&high));
    assert_snapshot!("boot_interrupts", low);
}

/// An interrupt can come after every instruction: no code keeps something
/// below the stack pointer.
#[test]
fn a_trap_after_every_instruction() {
    let d = Dir::new("traps", "steps.tsr", "");
    let (without, with) = (d.boot(Start::With(0)), d.boot(Start::Traps));
    assert_eq!(without, with.replacen("trapped\n", "", 1));
    assert_snapshot!("boot_traps", with);
}

/// The flows of the package `kernel`: they hand over, end, and are interrupted
/// in the middle of a computation. Then a stack overflows: that of a flow, and
/// the first one.
#[test]
fn flows() {
    let d = Dir::new("flows", "flows.tsr", "");
    let ends = std::thread::scope(|s| {
        let runs = [0, 1, 2, 3].map(|n| {
            let d = &d;
            s.spawn(move || format!("== {n}\n{}", d.boot(Start::With(n))))
        });
        runs.map(|r| r.join().unwrap()).concat()
    });
    // How often a function fits on a stack depends on the compiler.
    let mut lines: Vec<&str> = ends.lines().filter(|l| !l.contains("… and")).collect();
    lines.dedup();
    assert_snapshot!("boot_flows", lines.join("\n") + "\n");
}

/// A release build does the same: with every part of the package, with flows
/// and with interrupts.
#[test]
fn release_builds() {
    let ends = |program: &str, mode| {
        let d = Dir::build(&format!("both-{mode}-{program}"), program, HIGH, mode);
        let runs = |n: &u32| *n == 0 || program != "whole.tsr";
        let ends = (0..3).filter(runs).map(|n| d.boot(Start::With(n)));
        let text = without_address(&ends.collect::<String>());
        // How often a function fits on a stack depends on the compiler.
        let mut lines: Vec<String> = text.lines().map(String::from).collect();
        lines.retain(|l| !l.contains("… and"));
        lines.dedup();
        lines
    };
    std::thread::scope(|s| {
        for program in ["whole.tsr", "flows.tsr", "interrupts.tsr", "pages.tsr"] {
            s.spawn(move || {
                assert_eq!(
                    ends(program, "debug"),
                    ends(program, "release"),
                    "{program}"
                );
            });
        }
    });
}

/// How long it takes to switch to another flow and back, in ticks of the clock
/// of the processor. It needs `/dev/kvm`, where the processor itself runs the
/// instructions:
///
/// `cargo test -p driver --test boot -- --ignored --no-capture speed`
#[test]
#[ignore = "a measurement"]
fn speed_of_a_switch() {
    let how = ["-accel", "kvm", "-cpu", "host"];
    let builds = ["debug", "release"].map(|mode| {
        let d = Dir::build(&format!("speed-{mode}"), "speed.tsr", HIGH, mode);
        (mode, d.loaded(Start::With(0)))
    });
    for round in 0..3 {
        for (mode, (_, loader)) in &builds {
            let says = boot_with(&how, loader, round);
            let ticks: Vec<&str> = says.lines().collect();
            println!("{mode}: package {}, addresses {}", ticks[0], ticks[1]);
        }
    }
}

/// How often to boot the same program.
fn boots() -> u32 {
    std::env::var("TSOOTR_BOOTS").map_or(12, |n| n.parse().expect("a number"))
}

/// The clock of the computer, and pages that its processor looks up. It refuses
/// what a page doesn't allow.
#[test]
fn devices_and_pages() {
    let d = Dir::new("pages", "pages.tsr", HIGH);
    let ends = std::thread::scope(|s| {
        let runs = [0, 1, 2, 3].map(|n| {
            let d = &d;
            s.spawn(move || format!("== {n}\n{}", d.boot(Start::With(n))))
        });
        runs.map(|r| r.join().unwrap()).concat()
    });
    assert_snapshot!("boot_pages", ends);
}

/// A small kernel with every part of the package `kernel`, several times: the
/// timer interrupts it anywhere.
#[test]
fn a_whole_kernel() {
    let loader = Dir::new("whole", "whole.tsr", HIGH).loaded(Start::With(0));
    let expected = boot(&loader.1, 0);
    let mut lines: Vec<&str> = expected.lines().collect();
    // The tasks end in any order.
    lines.sort();
    assert_snapshot!("boot_whole", lines.join("\n") + "\n");
    // More emulators than the computer has processors: the timer interrupts
    // other places when an emulator has to wait. 4 of 10 boots failed this way
    // when the flows shared the count of the `drop`s that run.
    let processors = std::thread::available_parallelism().map_or(1, |n| n.get());
    let times = boots().div_ceil(4).max(24);
    many_at_once(&loader.1, &expected, times, processors * 2);
}

/// Boots a loader so often. It has to write `expected` each time.
fn many(loader: &Path, expected: &str, times: u32) {
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get().min(4));
    many_at_once(loader, expected, times, workers);
}

fn many_at_once(loader: &Path, expected: &str, times: u32, workers: usize) {
    let next = AtomicU32::new(1);
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| {
                loop {
                    let n = next.fetch_add(1, Ordering::Relaxed);
                    if n >= times {
                        break;
                    }
                    assert_eq!(boot(loader, n), expected, "boot {n}");
                }
            });
        }
    });
}

/// Every boot writes the same: it handles a few interrupts of the timer, and
/// ends.
#[test]
fn many_boots() {
    let loader = Dir::new("many", "interrupts.tsr", "").loaded(Start::With(3));
    let expected = boot(&loader.1, 0);
    assert_snapshot!("boot_short", expected);
    many(&loader.1, &expected, boots());
}

/// The same for the flows, which the timer interrupts anywhere. They take
/// longer, so they boot less often.
#[test]
fn many_boots_with_flows() {
    let loader = Dir::new("many-flows", "flows.tsr", "").loaded(Start::With(0));
    many(&loader.1, &boot(&loader.1, 0), boots().div_ceil(4));
}
