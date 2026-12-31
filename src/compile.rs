//! Stands between cargo and the compiler, and between the compiler and the linker, for the crates of the workspace only.
use crate::{image, parts};
use std::{env, fs, path::Path, path::PathBuf, process::Command, process::exit};

/// The name this program has when it is called as the linker. The compiler judges a linker by its name; this one tells it nothing.
pub const LINKER: &str = "still-joins";
const REAL: &str = "STILL_REAL_LINKER";
const KIND: &str = "STILL_KIND";
/// A program that is no test, but that a test may start.
pub const STARTED: &str = "started";
/// The programs whose tests are done sooner than the list of their parts would be: no list is made for those.
pub const BRIEF: &str = "brief";

fn code(status: std::io::Result<std::process::ExitStatus>, what: &str) -> i32 {
    status.map(|s| s.code().unwrap_or(1)).unwrap_or_else(|e| {
        eprintln!("cargo still: {what} does not start: {e}");
        1
    })
}

/// Called by cargo as `cargo-still rustc <what rustc gets>`.
pub fn compile(rustc: &str, args: &[String]) -> ! {
    let mut c = Command::new(rustc);
    c.args(args);
    let after = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).map(|s| &**s);
    let name = after("--crate-name").unwrap_or("___");
    let target = after("--target").or(args.iter().find_map(|a| a.strip_prefix("--target="))).unwrap_or(env!("STILL_HOST"));
    let free_windows = target.contains("-windows-gnu");
    if name != "___" && target.starts_with("x86_64-") {
        if free_windows {
            // Each function in a section of its own, as every other target has it. For this one rustc still calls the choice unstable, and has to be told that we know.
            c.arg("-Zfunction-sections=yes").env("RUSTC_BOOTSTRAP", "1");
        }
        let harness = args.iter().any(|a| a == "--test");
        let plain = args.windows(2).any(|w| w[0] == "--cfg" && w[1] == "test");
        let joins = env::current_exe().ok().map(|e| e.with_file_name(format!("{LINKER}{}", env::consts::EXE_SUFFIX))).filter(|j| j.is_file());
        let program = after("--crate-type") == Some("bin") && !name.starts_with("build_script_");
        if let Some(joins) = joins.filter(|_| harness || plain || program) {
            let theirs = args.iter().filter_map(|a| a.strip_prefix("-Clinker=").or(a.strip_prefix("linker="))).next_back();
            let default = if target.contains("-msvc") {
                "link.exe"
            } else if target.contains("-windows-gnullvm") {
                "x86_64-w64-mingw32-clang"
            } else if free_windows {
                "x86_64-w64-mingw32-gcc"
            } else {
                "cc"
            };
            c.env(REAL, theirs.unwrap_or(default))
                .env(
                    KIND,
                    if harness {
                        "harness"
                    } else if plain {
                        "plain"
                    } else {
                        STARTED
                    },
                )
                .arg(format!("-Clinker={}", joins.display()));
            if args.iter().any(|a| a == "strip=symbols" || a == "-Cstrip=symbols") {
                c.arg("-Cstrip=none");
            }
            // with a linker of another name rustc no longer sees that it must bring its own small libraries along
            if target.ends_with("-windows-gnu")
                && cfg!(windows)
                && !env::split_paths(&env::var_os("PATH").unwrap_or_default()).any(|d| d.join("x86_64-w64-mingw32-gcc.exe").is_file())
            {
                c.arg("-Clink-self-contained=yes");
            }
        }
    }
    exit(code(c.status(), rustc))
}

/// What the linker was really given: a long list comes in a file.
fn spelled_out(args: &[String]) -> Vec<String> {
    let mut out = vec![];
    for a in args {
        let Some(bytes) = a.strip_prefix('@').and_then(|f| fs::read(f).ok()) else {
            out.push(a.clone());
            continue;
        };
        if bytes.starts_with(&[0xFF, 0xFE]) {
            let wide: Vec<u16> = bytes[2..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            out.extend(String::from_utf16_lossy(&wide).lines().map(|l| l.trim().trim_matches('"').replace("\\\"", "\"")));
            continue;
        }
        for l in String::from_utf8_lossy(&bytes).lines() {
            let (mut word, mut c) = (String::new(), l.trim_matches('"').chars());
            while let Some(x) = c.next() {
                word.push(if x == '\\' { c.next().unwrap_or('\\') } else { x });
            }
            out.push(word);
        }
    }
    out
}

/// Called by rustc as the linker: links as asked, and writes `<program>.parts` beside the program.
pub fn link(args: &[String]) -> ! {
    let all = spelled_out(args);
    let microsoft = all.iter().find_map(|a| a.get(..5).filter(|k| k.eq_ignore_ascii_case("/OUT:")).map(|_| a[5..].to_string()));
    let out = microsoft.clone().or_else(|| all.iter().position(|a| a == "-o").and_then(|i| all.get(i + 1)).cloned()).unwrap_or_default();
    let (map, parts) = (PathBuf::from(format!("{out}.map")), PathBuf::from(format!("{out}.parts")));
    let _ = fs::remove_file(&parts);
    let real = env::var(REAL).unwrap_or("cc".into());
    let more = if microsoft.is_some() { format!("/MAP:{}", map.display()) } else { "-Wl,-t".into() }; // -t: say which files went in
    let done = Command::new(&real).args(args).arg(more).output();
    let Ok(done) = done.map_err(|e| eprintln!("cargo still: the linker {real} does not start: {e}")) else { exit(1) };
    if !done.status.success() {
        let _ = fs::remove_file(&map);
        exit(code(Command::new(&real).args(args).status(), &real)); // as if we were not here
    }
    let kind = env::var(KIND).unwrap_or("harness".into());
    let me = env::current_exe().unwrap_or_default();
    let brief = Path::new(&out).file_name().is_some_and(|n| me.with_file_name(BRIEF).join(n).is_file());
    let work = || {
        let files: Vec<PathBuf> = all.iter().filter(|a| [".o", ".obj", ".rlib"].iter().any(|e| a.ends_with(e))).map(PathBuf::from).filter(|p| p.is_file()).collect();
        let exe = fs::read(&out).ok()?;
        let (functions, more) = if microsoft.is_some() {
            let libs: Vec<&String> = all.iter().filter(|a| a.to_lowercase().ends_with(".lib")).collect();
            (image::functions_of_map(&String::from_utf8_lossy(&fs::read(&map).ok()?))?, format!("{:?} {libs:?}", env::var_os("LIB")))
        } else {
            (image::functions(&exe)?, system_files(&String::from_utf8_lossy(&done.stdout)))
        };
        if brief {
            return parts::write_brief(&functions, &image::as_it_runs(Path::new(&out))?, &kind, &parts);
        }
        parts::write(&files, &functions, &(more + &told(&all, &out)), &kind, &parts)
    };
    let written = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).ok().flatten();
    if written.is_none() {
        // then this program counts as a whole
        let whole = image::as_it_runs(Path::new(&out)).unwrap_or_default();
        let _ = fs::write(&parts, format!("{kind}\n{whole}\n{whole}\n"));
    }
    if kind == STARTED {
        // for who meets this program later, wherever it was copied to: the same as long as all its parts are
        let rows = fs::read_to_string(&parts).unwrap_or_default();
        let sum = rows.lines().nth(2).unwrap_or_default();
        if let Some(whole) = image::as_it_runs(Path::new(&out)) {
            let _ = fs::create_dir_all(me.with_file_name(STARTED));
            let _ = fs::write(me.with_file_name(STARTED).join(whole), sum);
        }
        let _ = fs::remove_file(&parts);
    }
    let _ = fs::remove_file(&map);
    exit(0)
}

/// What the linker was told beside the files to join: numbers it fills in, scripts it follows. Folders do not count, nor names that are new each time.
fn told(all: &[String], made: &str) -> String {
    let ours = [".o", ".obj", ".rlib", ".a", ".lib", ".so", ".dll", ".exe"];
    let mut out = String::new();
    for word in all.iter().flat_map(|a| a.split([',', '='])) {
        let folder = word.contains('\\') || word.rfind('/').is_some_and(|i| i > 0);
        let path = word.trim_start_matches("-T");
        if !folder {
            out += word;
        } else if !word.ends_with(made) && !ours.iter().any(|e| path.ends_with(e)) && !path.contains(".so.") && Path::new(path).is_file() {
            out += &crate::sum::Sum::of(&fs::read(path).unwrap_or_default());
        }
        out.push(' ');
    }
    out
}

/// Out of what the linker said: everything that went in beside our own objects, by name and content.
fn system_files(said: &str) -> String {
    let mut all: Vec<String> = said
        .lines()
        .map(|l| l.trim().trim_start_matches('(').split(")").next().unwrap_or_default().split('(').next().unwrap_or_default().trim())
        .filter(|f| {
            let name = f.rsplit(['/', '\\']).next().unwrap_or_default();
            !name.contains(".rlib") && !name.contains(".rcgu.o") && name != "symbols.o" && !name.ends_with(".so") && !name.contains(".so.")
        })
        .filter_map(|f| Some(format!("{} {}", Path::new(f).file_name()?.to_string_lossy(), crate::sum::Sum::of(&fs::read(f).ok()?))))
        .collect();
    all.sort();
    all.dedup();
    all.join(" ")
}
