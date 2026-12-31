//! `cargo still`: only reruns the tests your change can affect. See README.md.
mod compile;
mod follow;
mod image;
#[cfg(target_os = "linux")]
mod linux;
mod memory;
mod object;
mod parts;
mod run;
mod sum;
#[cfg(windows)]
mod windows;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let stem = |p: &String| std::path::Path::new(p).file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default();
    // cargo and rustc call this program again, in the place of the compiler, the linker and whoever starts a test
    if args.first().map(stem).as_deref() == Some(compile::LINKER) {
        compile::link(&args[1..]);
    }
    match args.get(1).map(stem).as_deref() {
        Some("__note") => run::note(&args[2..]),
        Some("rustc") => compile::compile(&args[1], &args[2..]),
        Some(_) if std::env::var_os(run::NOTES).is_some() => compile::compile(&args[1], &args[2..]),
        Some("still") => run::still(&args[2..]),
        _ => run::still(&args[1..]),
    }
}
