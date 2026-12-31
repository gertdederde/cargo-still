//! The command itself: has cargo build, finds the tests, leaves out what is the same, and runs the others side by side.
use crate::{
    compile, image,
    memory::{Memory, Now},
    parts::Parts,
};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio, exit};
use std::sync::Mutex;
use std::time::{Instant, SystemTime};
use std::{collections::HashMap, env, ffi::OsString, fs};

pub const NOTES: &str = "STILL_NOTES";
const HELP: &str = "\
cargo still: only reruns the tests your change can affect

Usage: cargo still [--all] [--why] [what cargo test takes] [-- what a test program takes]

  --all   run every test, also what would be left out; a red one among those is named
  --why   say of each test why it runs again
  --forget   forget what passed, and stop

Settings of a test program: only names, --exact, --skip, --ignored and --include-ignored count.";

fn stop(why: &str) -> ! {
    eprintln!("cargo still: {why}");
    exit(1)
}

/// What cargo set for one test program: it calls this in place of the program.
struct Program {
    exe: PathBuf,
    args: Vec<String>,
    folder: PathBuf,
    environment: Vec<(OsString, OsString)>,
}

/// Called by cargo as `cargo-still __note <program> <arguments>`. A program of ours is written down for later; any other one (a test in the documentation) just runs.
pub fn note(args: &[String]) -> ! {
    let exe = PathBuf::from(&args[0]);
    let beside = PathBuf::from(format!("{}.parts", args[0]));
    let (Some(notes), true) = (env::var_os(NOTES), beside.is_file()) else {
        exit(Command::new(&exe).args(&args[1..]).env_remove(NOTES).status().map_or(101, |s| s.code().unwrap_or(101)));
    };
    let mut text = String::new();
    let exe = fs::canonicalize(&exe).unwrap_or(exe);
    let hex = |s: &std::ffi::OsStr| s.as_encoded_bytes().iter().map(|b| format!("{b:02x}")).collect::<String>();
    for (kind, what) in [("exe", exe.as_os_str().to_owned()), ("dir", env::current_dir().unwrap_or_default().into())].into_iter().chain(args[1..].iter().map(|a| ("arg", a.into())))
    {
        text += &format!("{kind} {}\n", hex(&what));
    }
    for (k, v) in env::vars_os().filter(|v| v.0 != NOTES) {
        text += &format!("env {} {}\n", hex(&k), hex(&v));
    }
    let name = format!("{:x}-{}", SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_nanos()), std::process::id());
    if fs::write(Path::new(&notes).join(name), text).is_err() {
        stop("cannot write down which tests there are");
    }
    exit(0)
}

fn read_note(path: &Path) -> Option<Program> {
    let back = |s: &str| {
        let bytes: Vec<u8> = (0..s.len() / 2).filter_map(|i| u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()).collect();
        // SAFETY: these are the bytes of an OsStr, written by this same program on this same machine
        unsafe { OsString::from_encoded_bytes_unchecked(bytes) }
    };
    let mut p = Program { exe: PathBuf::new(), args: vec![], folder: PathBuf::new(), environment: vec![] };
    for l in fs::read_to_string(path).ok()?.lines() {
        let (kind, what) = l.split_once(' ')?;
        match kind {
            "exe" => p.exe = back(what).into(),
            "dir" => p.folder = back(what).into(),
            "arg" => p.args.push(back(what).to_string_lossy().into_owned()),
            _ => p.environment.push(what.split_once(' ').map(|(k, v)| (back(k), back(v)))?),
        }
    }
    Some(p)
}

impl Program {
    fn command(&self) -> Command {
        let mut c = Command::new(&self.exe);
        c.current_dir(&self.folder).env_clear().envs(self.environment.iter().cloned()).stdin(Stdio::null());
        for word in ["TERM", "TERMINFO", "TERMINFO_DIRS"] {
            c.env_remove(word); // how a window writes its colours is no reason to test again in another one
        }
        c
    }
    /// The names of its tests, or what it said when it could not even tell them.
    fn list(&self) -> Result<Vec<String>, String> {
        let mut args = vec![];
        let mut rest = self.args.iter();
        while let Some(a) = rest.next() {
            match &**a {
                "--exact" | "--ignored" | "--include-ignored" => args.push(a.clone()),
                "--skip" => args.extend([a.clone(), rest.next().cloned().unwrap_or_default()]),
                "--test-threads" | "--format" | "--color" | "--logfile" | "-Z" | "--shuffle-seed" => drop(rest.next()),
                a if a.starts_with('-') && !a.starts_with("--skip=") => {}
                _ => args.push(a.clone()),
            }
        }
        let names = |more: &[&str]| -> Result<Vec<String>, String> {
            let out = self.command().args(&args).args(["--list", "--format", "terse"]).args(more).output().map_err(|e| e.to_string())?;
            let said = String::from_utf8_lossy(&out.stdout);
            if !out.status.success() {
                return Err(format!("{said}{}it ends with {}", String::from_utf8_lossy(&out.stderr), out.status));
            }
            Ok(said.lines().filter_map(|l| l.strip_suffix(": test").map(String::from)).collect())
        };
        let all = names(&[])?;
        if args.iter().any(|a| a == "--ignored" || a == "--include-ignored") {
            return Ok(all);
        }
        let ignored = names(&["--ignored"])?;
        Ok(all.into_iter().filter(|n| !ignored.contains(n)).collect())
    }
}

struct Test<'a> {
    program: &'a Program,
    now: &'a Now<'a>,
    /// The test's own name; none for a program without the usual test frame, which runs whole.
    name: Option<String>,
    id: String,
    /// Would have been left out, without `--all`.
    same: bool,
    seconds: f32,
}

/// One word out of what `cargo metadata` says.
fn word(json: &str, key: &str) -> Option<String> {
    let key = format!("\"{key}\":\"");
    let (mut out, mut c) = (String::new(), json[json.rfind(&key)? + key.len()..].chars());
    loop {
        match c.next()? {
            '"' => return Some(out),
            '\\' => out.push(c.next()?),
            x => out.push(x),
        }
    }
}

/// Also returns a lock that is held to the end: a second one at the same time would build other programs under the first.
fn setup(target: &Path) -> std::io::Result<(PathBuf, PathBuf, fs::File)> {
    let still = target.join("still");
    fs::create_dir_all(&still)?;
    let lock = fs::File::create(still.join("lock"))?;
    if lock.try_lock().is_err() {
        eprintln!("cargo still: another one is busy in this target folder; waiting for it");
        lock.lock()?;
    }
    let me = env::current_exe()?;
    let mine = still.join(format!("cargo-still{}", env::consts::EXE_SUFFIX));
    let joins = still.join(format!("{}{}", compile::LINKER, env::consts::EXE_SUFFIX));
    let bytes = fs::read(&me)?;
    for to in [&mine, &joins] {
        if fs::read(to).ok().as_ref() != Some(&bytes) {
            let part = to.with_extension("new");
            fs::copy(&me, &part)?;
            let _ = fs::remove_file(to);
            fs::rename(part, to)?;
        }
    }
    let notes = still.join(format!("notes-{}", std::process::id()));
    let _ = fs::remove_dir_all(&notes);
    fs::create_dir_all(&notes)?;
    Ok((mine, notes, lock))
}

pub fn still(args: &[String]) -> ! {
    let (mut all, mut why, mut forget) = (false, false, false);
    let cut = args.iter().position(|a| a == "--").unwrap_or(args.len());
    let mut rest: Vec<String> = args[..cut]
        .iter()
        .filter(|a| match &***a {
            "--all" => {
                all = true;
                false
            }
            "--why" => {
                why = true;
                false
            }
            "--forget" => {
                forget = true;
                false
            }
            _ => true,
        })
        .cloned()
        .collect();
    if rest.iter().any(|a| a == "-h" || a == "--help") {
        println!("{HELP}");
        exit(0);
    }
    let cargo = env::var_os("CARGO").unwrap_or("cargo".into());
    if !cfg!(all(target_arch = "x86_64", any(target_os = "linux", windows))) {
        eprintln!("cargo still: only 64 bit x86 on Linux and Windows is followed; here all tests run, by cargo test");
        exit(Command::new(cargo).arg("test").args(rest).args(&args[cut..]).status().map_or(1, |s| s.code().unwrap_or(1)));
    }
    let host = env!("STILL_HOST");
    let runner = |me: &Path, list: bool| {
        let me = me.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\"");
        if list { format!("target.{host}.runner=[\"{me}\",\"__note\"]") } else { format!("target.{host}.runner=\"{me} __note\"") }
    };
    let mut about = Command::new(&cargo);
    about.args(["metadata", "--no-deps", "--format-version", "1"]);
    if let Some(i) = rest.iter().position(|a| a == "--manifest-path") {
        about.args(&rest[i..(i + 2).min(rest.len())]);
    }
    // cargo takes a list only when a project's own runner is a list too, or absent
    let mut trial = Command::new(&cargo);
    trial.args(about.get_args()).arg("--config").arg(runner(Path::new("x"), true));
    let list = trial.output().is_ok_and(|o| o.status.success());
    let about = about.stderr(Stdio::inherit()).output().unwrap_or_else(|e| stop(&format!("cargo does not start: {e}")));
    let about = String::from_utf8_lossy(&about.stdout);
    let (Some(target), Some(root)) = (word(&about, "target_directory"), word(&about, "workspace_root")) else { stop("this is no cargo project") };
    let (target, root) = (PathBuf::from(target), PathBuf::from(root));
    if forget {
        let _ = fs::remove_dir_all(target.join("still").join("passed"));
        exit(0);
    }
    let (me, notes, _lock) = setup(&target).unwrap_or_else(|e| stop(&format!("cannot write in {}: {e}", target.display())));

    // cargo builds, and calls `note` for each test program instead of running it
    let begun = Instant::now();
    if !rest.iter().any(|a| a == "--no-fail-fast") {
        rest.push("--no-fail-fast".into());
    }
    rest.extend(["--config".into(), runner(&me, list)]);
    let built = Command::new(&cargo).arg("test").args(&rest).args(&args[cut..]).env("RUSTC_WORKSPACE_WRAPPER", &me).env(NOTES, &notes).status();
    let documentation = built.map_or(1, |s| s.code().unwrap_or(1)); // it fails when it cannot build, or a test in the documentation is red
    let mut written: Vec<PathBuf> = fs::read_dir(&notes).into_iter().flatten().flatten().map(|f| f.path()).collect();
    written.sort();
    let programs: Vec<Program> = written.iter().filter_map(|p| read_note(p)).collect();
    let _ = fs::remove_dir_all(&notes);
    if programs.is_empty() {
        exit(documentation);
    }
    let built = begun.elapsed().as_secs_f32();

    let memory = Memory::new(&root, &target);
    let read: Vec<(Parts, String, Result<Vec<String>, String>)> = std::thread::scope(|s| {
        let all: Vec<_> = programs
            .iter()
            .map(|p| {
                s.spawn(|| {
                    let parts = Parts::read(Path::new(&format!("{}.parts", p.exe.display()))).unwrap_or_default();
                    let names = if parts.harness { p.list() } else { Ok(vec![]) };
                    (parts, image::as_it_runs(&p.exe).unwrap_or_default(), names)
                })
            })
            .collect();
        all.into_iter().map(|t| t.join().unwrap()).collect()
    });
    let (mut todo, mut left, mut saved, mut failed) = (vec![], 0, 0f32, 0);
    let now: Vec<Now> = programs.iter().zip(&read).map(|(p, r)| Now { parts: &r.0, whole: &r.1, environment: &p.environment }).collect();
    for ((program, (parts, _, names)), now) in programs.iter().zip(&read).zip(&now) {
        let word = |k: &str| program.environment.iter().find(|e| e.0 == k).map(|e| e.1.to_string_lossy().into_owned()).unwrap_or_default();
        let stem = program.exe.file_stem().unwrap_or_default().to_string_lossy();
        let bin = format!("{} {}", word("CARGO_PKG_NAME"), stem.rsplit_once('-').map_or(&*stem, |s| s.0));
        let names: Vec<Option<String>> = match names {
            Ok(names) if parts.harness => names.iter().cloned().map(Some).collect(),
            Ok(_) => vec![None],
            Err(said) => {
                failed += 1;
                println!("\n  FAILED {bin}: it does not start\n{said}");
                continue;
            }
        };
        for name in names {
            let id = format!("{bin} {}", name.clone().unwrap_or(["(all of it)"].into_iter().chain(program.args.iter().map(|a| &**a)).collect::<Vec<_>>().join(" ")));
            let known = memory.known(&id);
            let mut reasons: Vec<Option<String>> = known.iter().map(|k| memory.changed(now, k)).collect();
            let same = reasons.iter().position(|r| r.is_none());
            if let Some(i) = same
                && !all
            {
                left += 1;
                saved += known[i].seconds;
                continue;
            }
            if why {
                println!(
                    "  {id}: {}",
                    if same.is_some() {
                        "asked for by --all".into()
                    } else if reasons.is_empty() {
                        "did not pass here before, or can never be left out".to_string()
                    } else {
                        reasons.swap_remove(0).unwrap() + " changed"
                    }
                );
            }
            let seconds = known.first().map_or(f32::MAX, |k| k.seconds);
            todo.push(Test { program, now, name, id, same: same.is_some(), seconds });
        }
    }
    todo.sort_by(|a, b| b.seconds.total_cmp(&a.seconds)); // the longest first
    let (count, hands) = (todo.len(), std::thread::available_parallelism().map_or(4, |n| n.get()));
    println!("\nstill: {} tests, {count} to run, {left} unchanged ({saved:.1} s of work left out); built in {built:.1} s", count + left);
    let (red, never) = (Mutex::new(vec![]), Mutex::new(vec![]));
    let queue = Mutex::new(todo.into_iter());
    std::thread::scope(|s| {
        for _ in 0..hands {
            s.spawn(|| {
                loop {
                    let Some(t) = queue.lock().unwrap().next() else { return };
                    match once(&t, &memory, &target) {
                        Ok(Ok(())) => {}
                        Ok(Err(why)) => never.lock().unwrap().push((t.id.clone(), why)),
                        Err(said) => red.lock().unwrap().push((t, said)),
                    }
                }
            });
        }
    });
    // what was red beside others is tried once more alone, and not looked at
    let broken = failed;
    for (t, _) in red.into_inner().unwrap() {
        let (ok, said) = plain(&t, &target);
        if ok {
            println!("  passed only when it ran alone: {}", t.id);
            continue;
        }
        failed += 1;
        println!("\n  FAILED {}\n{}", t.id, String::from_utf8_lossy(&said));
        if t.same {
            println!(
                "  This one would have been left out: nothing it used the last time has changed. Either it leans on something that cannot be seen (the clock, chance), or cargo still is wrong."
            );
        }
    }
    let never = never.into_inner().unwrap();
    if !never.is_empty() {
        let mut by: HashMap<String, usize> = HashMap::new();
        never.iter().for_each(|n| *by.entry(n.1.clone()).or_default() += 1);
        println!("still: {} passed but will run every time{}", never.len(), if why { ":" } else { " (--why says why)" });
        if why {
            never.iter().for_each(|(id, why)| println!("  {id}: {why}"))
        }
    }
    println!("still: {} passed or unchanged, {failed} failed, {:.1} s", count + left + broken - failed, begun.elapsed().as_secs_f32());
    exit(if failed > 0 { 101 } else { documentation });
}

fn said_in(target: &Path, t: &Test) -> PathBuf {
    target.join("still").join(format!("said-{}-{}", std::process::id(), &crate::sum::Sum::of(t.id.as_bytes())[..16]))
}
fn prepared(t: &Test, said: &Path) -> Command {
    let mut c = t.program.command();
    if let Some(name) = &t.name {
        c.args([name, "--exact", "--nocapture", "--include-ignored"]);
    } else {
        c.args(&t.program.args);
    }
    if let Ok(f) = fs::File::create(said)
        && let Ok(g) = f.try_clone()
    {
        c.stdout(f).stderr(g);
    }
    c
}
/// Runs a test without looking.
fn plain(t: &Test, target: &Path) -> (bool, Vec<u8>) {
    let said = said_in(target, t);
    let ok = prepared(t, &said).status().is_ok_and(|s| s.success());
    let text = fs::read(&said).unwrap_or_default();
    let _ = fs::remove_file(&said);
    (ok, text)
}
/// Runs a test and looks: passed and remembered, passed but never to be left out (why), or red.
fn once(t: &Test, memory: &Memory, target: &Path) -> Result<Result<(), String>, Vec<u8>> {
    let said = said_in(target, t);
    let mut c = prepared(t, &said);
    let (began, clock) = (SystemTime::now(), Instant::now());
    #[cfg(target_os = "linux")]
    let seen = crate::linux::run(&mut c, &t.program.exe, &t.now.parts.at);
    #[cfg(windows)]
    let seen = crate::windows::run(&mut c, &t.program.exe, &t.now.parts.at);
    #[cfg(not(any(target_os = "linux", windows)))]
    let seen: std::io::Result<crate::follow::Seen> = Err(std::io::Error::other(format!("{c:?}")));
    let seconds = clock.elapsed().as_secs_f32();
    let text = fs::read(&said).unwrap_or_default();
    let _ = fs::remove_file(&said);
    if !seen.as_ref().is_ok_and(|s| s.ok) {
        memory.forget(&t.id, t.now); // red once is reason enough to look again the next time
    }
    match seen {
        Ok(seen) if seen.ok => Ok(memory.learn(&seen, t.now, t.name.as_deref(), seconds, began).map(|k| memory.keep(&t.id, k))),
        Ok(_) => Err(text),
        // it cannot be followed here (a container that forbids it): then it only runs
        Err(e) => match plain(t, target) {
            (true, _) => Ok(Err(format!("it cannot be followed here: {e}"))),
            (false, text) => Err(text),
        },
    }
}
