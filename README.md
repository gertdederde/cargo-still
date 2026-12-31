# cargo still

Only reruns the Rust tests your change can affect. Works on Linux and Windows.

The first time a test passes, `cargo still` remembers what it went through: every function, the numbers and tables those functions read, every file it opened and every environment variable it asked for. Next time a test only runs when one of those is different. It compares the compiled machine code, not the text, so a comment or a moved function reruns nothing.

To follow a test costs time too. So the first time the tests of a program run together, exactly as `cargo test` runs them. If that took less than 2 seconds it stays so: they run again together when anything in that program changes. If it took longer, each test is followed by itself after the next change, and from then on only those that the change can affect run. (With very slow tests you can have that from the first run: `cargo still --each`.)

## Try it

```
cargo install --git https://github.com/gertdederde/cargo-still
cd your-project
cargo still
```

You need Rust 1.89 or newer. It takes what `cargo test` takes (`cargo still -p my_crate --test parser`), and:

| | |
|---|---|
| `cargo still --all` | runs everything, and shouts when a test fails that it would have left out |
| `cargo still --why` | says why a test runs every time |
| `cargo still --forget` | forgets all it knows |
| `cargo still --each` | follows each test by itself, also the quick ones |

It keeps its notes in your `target` folder.

## What it wins

On a Windows laptop (12 threads), library and integration tests, in seconds, with an earlier version:

| | first run | nothing changed | a comment added |
|---|---|---|---|
| 14 slow tests of a game | 79 | 3 | 5 |
| aho-corasick, 163 tests | 9.3 | 0.7 | 4.4 |
| semver, 34 tests | 2.8 | 0.7 | 3.6 |

So: a lot when your tests are slow, nothing when they are quick and building takes the time. The game's row is an earlier version of this tool that was made for that game alone.

12 mistakes were put into the code of the last two, one at a time (`==` into `!=`, `<` into `>=` and the like). Plain `cargo test` went red on 6 of them, and `cargo still` failed the same tests each time. Nobody's tests saw the other 6. On Linux the same was done with 102 mistakes in semver, hashbrown, indexmap and tempfile: 46 turned a test red, and none of those tests would have been left out.

## What it can't do

- Only 64 bit x86, Linux and Windows. Anywhere else it simply runs `cargo test`.
- A test that writes files among your sources, that changes a file which was there before, that leaves something behind which was not there, or that could not be followed, runs every time. So does one that starts `cargo` in the same `target` folder.
- The line and column that a panic (or `Location::caller()`) tells do not count as a change, or every comment would. A test that checks that number can be left out wrongly. So can one whose data looks just like such a place (the name of a real source file here, with a line and column in it), and one that looks at the time a file was last changed or at what the system tells in `/proc`, `/sys` or the registry.
- A test that leans on the clock, on chance or on the network can change its outcome with nothing for us to see. Run `cargo still --all` now and then, and plain `cargo test` in CI.
- The tests of a quick test program run in one process, as with `cargo test`; those of a slower one each in their own, as with nextest. Tests that need each other in one process, or that are in each other's way there, can behave otherwise. A test that fails beside others is run once more alone (of those that ran together, until one is red alone too); if it passes then, it says so and counts as passed.
- A program that your test starts counts as a whole, and with it all environment variables (on Linux). So such tests run more often, on Windows after every build.
- With `harness = false` the whole program is one test. Of what stands behind `--`, the ordinary test programs only get names, `--exact`, `--skip`, `--ignored` and `--include-ignored`.
- A runner or a `RUSTC_WORKSPACE_WRAPPER` of your own is not used.
- Windows with the MSVC toolchain is written but was never tried. On `x86_64-pc-windows-gnu` it switches on one unstable compiler option for your own crates (`-Zfunction-sections`), because without it all functions lie in one heap there.
- Tests in the documentation are run by `cargo test` each time (`--tests` leaves them out).
- A slow test program runs whole twice before it wins you anything: the first time, and after the first change. That second time it is followed like a debugger would, and can be slower than usual.
- On Windows a first run once stood still for more than 100 seconds, and we don't know why. In the 45 runs after it, it didn't happen again.
- It is young: tried on a handful of projects.

## Beside the others

Measured on Linux, 4 processors of 2.3 GHz, 31 December 2026: rustc 1.100.1, cargo-nextest 0.9.155, cargo-affected 0.4.1. Library and integration tests, building included. We measured this ourselves, and 1 of the tools is ours.

**Seconds, everything built before, the best of 3.** "Before" is `cargo still` one version ago, when it followed every test from the first run.

| | | `cargo test` | nextest | cargo-affected | cargo still | before |
|---|---|---|---|---|---|---|
| nothing changed | semver | 0.1 | 0.2 | 0.2 | 0.1 | 0.1 |
| | tempfile | 0.3 | 0.3 | 0.2 | 0.1 | 0.1 |
| | indexmap | 0.3 | 0.5 | 0.2 | 0.1 | 0.1 |
| | petgraph | 0.3 | 0.7 | 0.2 | 0.1 | 0.3 |
| | aho-corasick | 2.2 | 2.4 | 0.1 | 0.0 | 0.1 |
| | bytes | 0.7 | 8.6 | 0.2 | 0.1 | 0.2 |
| | rayon | 15.1 | 11.9 | 0.2 | 0.2 | 0.4 |
| a comment on top of `lib.rs` | semver | 0.2 | 0.3 | 0.5 | 0.3 | 0.4 |
| | tempfile | 0.6 | 0.6 | 0.7 | 0.4 | 0.5 |
| | indexmap | 0.8 | 0.9 | 1.1 | 0.6 | 0.7 |
| | petgraph | 2.0 | 2.0 | 2.3 | 1.6 | 1.9 |
| | aho-corasick | 3.0 | 3.0 | 3.1 | 0.5 | 0.6 |
| | bytes | 1.5 | 8.8 | 9.1 | 0.8 | 1.0 |
| | rayon | 16.4 | 13.8 | 13.8 | 2.6 | 3.0 |
| the first time | semver | 0.1 | 0.2 | 0.5 | 0.1 | 0.2 |
| | tempfile | 0.3 | 0.3 | 0.9 | 2.4 | 1.7 |
| | indexmap | 0.3 | 0.5 | 2.0 | 0.3 | 1.4 |
| | petgraph | 0.3 | 0.7 | 3.2 | 0.4 | 2.3 |
| | aho-corasick | 2.2 | 2.4 | 4.4 | 2.1 | 2.7 |
| | bytes | 0.7 | 8.6 | 12.2 | 0.9 | 9.6 |
| | rayon | 15.1 | 11.9 | 82.8 | 11.4 | 20.1 |

**Mistakes put into the code, one at a time** (`==` into `!=`, `<` into `>=`, `+` into `-` and the like), after a first run. Seconds are those of all changes together.

| | mistakes | turned a test red | missed by cargo-affected | missed by cargo still | `cargo test`, s | cargo-affected, s | cargo still, s |
|---|---|---|---|---|---|---|---|
| semver | 25 | 23 | 0 | 0 | 6.9 | 12.3 | 8.6 |
| tempfile | 25 | 9 | 0 | 0 | 13.8 | 13.2 | 14.0 |
| indexmap | 25 | 8 | 0 | 0 | 18.9 | 18.1 | 20.3 |
| petgraph | 19 | 11 | 0 | 0 | 30.5 | 31.5 | 31.3 |
| aho-corasick | 25 | 9 | 0 | 0 | 53.4 | 33.4 | 26.2 |
| bytes | 25 | 17 | 0 | 0 | 32.0 | 42.9 | 32.9 |
| rayon | 15 | 10 | 0 | 0 | 241.8 | 44.1 | 62.9 |
| together | 159 | 87 | 0 | 0 | 397.3 | 195.5 | 196.2 |

- **Where others win:** with quick tests plain `cargo test` is as fast after a real change, and needs nothing. In tempfile the first time takes 8 times as long here: one test there tries thousands of names for a socket, and each try is watched. After a change in rayon cargo-affected is faster. nextest shows failures better, and works on every system.
- Missed means: red with `cargo test`, and not run by the tool. One indexmap test picks its input by chance: it was red with `cargo test`, and ran and passed here.
- The slow programs had been followed once before the mistakes (`--each`). Without that the first change runs all of their tests.
- 2 mistakes made a test go on for ever and were left out.
- The mistakes for all but indexmap and bytes were measured just before a small last change, which makes a red run of quick tests shorter.

**What each can do**

| | cargo still | [cargo-affected](https://crates.io/crates/cargo-affected) | [nextest](https://nexte.st) | [Tuist](https://tuist.dev/en/docs/guides/features/selective-testing/rust) | [cargo-difftests](https://crates.io/crates/cargo-difftests) |
|---|---|---|---|---|---|
| Skips tests | yes | yes | no | yes | yes |
| Goes by | machine code, data, files and environment of each test | coverage and git | | coverage and git | coverage and the time or git diff of files |
| A file that a test reads | seen by itself | you name it and its tests | | you name it, and a change runs every test | not seen |
| Needs | nothing | nextest, llvm-tools, git | nothing | an account, llvm-tools, git | nightly, cargo-binutils |
| Linux | 64 bit x86 | yes | yes | yes | did not build with rustc 1.100.1 |
| Windows | 64 bit x86, GNU toolchain (MSVC never tried) | MSVC | yes | no | the same |
| macOS, ARM | no, runs `cargo test` | yes | yes | yes | the same |

Tuist was read about, not measured. [cargo-impact](https://crates.io/crates/cargo-impact), which reads the source, was not looked at.

## License

MIT or Apache-2.0, whichever you like.
