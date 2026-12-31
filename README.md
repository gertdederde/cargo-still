# cargo still

Only reruns the Rust tests your change can affect. Works on Linux and Windows.

The first time a test passes, `cargo still` remembers what it went through: every function, the numbers and tables those functions read, every file it opened and every environment variable it asked for. Next time a test only runs when one of those is different. It compares the compiled machine code, not the text, so a comment, a moved function or a new function nobody calls reruns nothing.

## Try it

```
cargo install --git https://github.com/gertdederde/cargo-still
cd your-project
cargo still
```

It takes what `cargo test` takes (`cargo still -p my_crate --test parser`), and:

| | |
|---|---|
| `cargo still --all` | runs everything, and shouts when a test fails that it would have left out |
| `cargo still --why` | says why a test runs every time |
| `cargo still --forget` | forgets all it knows |

It keeps its notes in your `target` folder.

## What it wins

On a Windows laptop (12 threads), library and integration tests, in seconds:

| | first run | nothing changed | a comment added |
|---|---|---|---|
| 14 slow tests of a game | 79 | 3 | 5 |
| aho-corasick, 163 tests | 9.3 | 0.7 | 4.4 |
| semver, 34 tests | 2.8 | 0.7 | 3.6 |

So: a lot when your tests are slow, nothing when they are quick and building takes the time. The game's row is an earlier version of this tool that was made for that game alone.

12 mistakes were put into the code of the last two, one at a time (`==` into `!=`, `<` into `>=` and the like). Plain `cargo test` went red on 6 of them, and `cargo still` failed the same tests each time. Nobody's tests saw the other 6.

## What it can't do

- Only 64 bit x86, Linux and Windows. Anywhere else it simply runs `cargo test`.
- A test that writes files among your sources, or that could not be followed, runs every time.
- A test that leans on the clock, on chance or on the network can change its outcome with nothing for us to see. Run `cargo still --all` now and then, and plain `cargo test` in CI.
- Tests in the documentation are left to `cargo test`.
- The first run is followed like a debugger would, and can be slower than usual.
- It is young: tried on a handful of projects.

## Others

[cargo-affected](https://crates.io/crates/cargo-affected) and [cargo-impact](https://crates.io/crates/cargo-impact) do something like this by other means: coverage with git's changed lines, and reading the source. They are not compared with this one yet.

## License

MIT or Apache-2.0, whichever you like.
