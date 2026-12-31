//! The command itself: has cargo build, finds the tests, leaves out what is the same, and runs the others side by side.
use crate::{
    compile,
    memory::{Known, Memory, Now},
    parts::Parts,
};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio, exit};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};
use std::{collections::HashSet, env, ffi::OsString, fs};

pub const NOTES: &str = "STILL_NOTES";
const WRAPPER: &str = "RUSTC_WORKSPACE_WRAPPER";
/// What the user had there.
const THEIRS: &str = "STILL_THEIR_WRAPPER";
const HELP: &str = "\
cargo still: only reruns the tests your change can affect

Usage: cargo still [--all] [--why] [what cargo test takes] [-- what a test program takes]

  --all   run every test, also what would be left out; a red one among those is named
  --why   say of each test why it runs again
  --each  follow each test by itself, also where running them together is quicker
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
        let mut c = Command::new(&exe);
        c.args(&args[1..]).env_clear().envs(as_without_us());
        exit(c.status().map_or(101, |s| s.code().unwrap_or(101)));
    };
    let mut text = String::new();
    let exe = fs::canonicalize(&exe).unwrap_or(exe);
    let hex = |s: &std::ffi::OsStr| s.as_encoded_bytes().iter().map(|b| format!("{b:02x}")).collect::<String>();
    for (kind, what) in [("exe", exe.as_os_str().to_owned()), ("dir", env::current_dir().unwrap_or_default().into())].into_iter().chain(args[1..].iter().map(|a| ("arg", a.into())))
    {
        text += &format!("{kind} {}\n", hex(&what));
    }
    for (k, v) in as_without_us() {
        text += &format!("env {} {}\n", hex(&k), hex(&v));
    }
    let name = format!("{:x}-{}", SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_nanos()), std::process::id());
    if fs::write(Path::new(&notes).join(name), text).is_err() {
        stop("cannot write down which tests there are");
    }
    exit(0)
}

/// The environment that a test would have had from cargo alone: one that starts cargo itself must not meet us.
fn as_without_us() -> Vec<(OsString, OsString)> {
    let ours = |k: &OsString| k == NOTES || k == WRAPPER || k == THEIRS;
    let theirs = env::var_os(THEIRS).map(|v| (WRAPPER.into(), v));
    env::vars_os().filter(|v| !ours(&v.0)).chain(theirs).collect()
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
    fn parts(&self) -> PathBuf {
        PathBuf::from(format!("{}.parts", self.exe.display()))
    }
    fn command(&self) -> Command {
        let mut c = Command::new(&self.exe);
        c.current_dir(&self.folder).env_clear().envs(self.environment.iter().cloned()).stdin(Stdio::null());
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
            Ok(said.lines().filter_map(|l| l.strip_suffix(": test").or(l.strip_suffix(": benchmark")).map(String::from)).collect())
        };
        let all = names(&[])?;
        if args.iter().any(|a| a == "--ignored" || a == "--include-ignored") {
            return Ok(all);
        }
        let ignored = names(&["--ignored"])?;
        Ok(all.into_iter().filter(|n| !ignored.contains(n)).collect())
    }
}

/// The tests of one program run together the first time, as with `cargo test`, and again as long as they take less than this: that is quicker than to follow each. Only when a slower one changed is each followed by itself. (Never end them half-way instead: they would leave things behind that make the next run red.)
const QUICK: Duration = Duration::from_secs(2);

/// A test program with all that is known of it.
struct Loaded<'a> {
    program: &'a Program,
    /// Its package and its own name.
    bin: String,
    together: Parts,
    each: OnceLock<Parts>,
}
impl<'a> Loaded<'a> {
    fn new(program: &'a Program) -> Loaded<'a> {
        let word = |k: &str| program.environment.iter().find(|e| e.0 == k).map(|e| e.1.to_string_lossy().into_owned()).unwrap_or_default();
        let stem = program.exe.file_stem().unwrap_or_default().to_string_lossy();
        let bin = format!("{} {}", word("CARGO_PKG_NAME"), stem.rsplit_once('-').map_or(&*stem, |s| s.0));
        Loaded { program, bin, together: Parts::read_together(&program.parts(), &program.exe).unwrap_or_default(), each: OnceLock::new() }
    }
    fn now(&self, together: bool) -> Now<'_> {
        let parts = if together { &self.together } else { self.each.get_or_init(|| Parts::read(&self.program.parts()).unwrap_or_default()) };
        Now { parts, whole: &self.together.whole, environment: &self.program.environment }
    }
    fn id(&self, what: &str) -> String {
        [&*self.bin, what].into_iter().chain(self.program.args.iter().map(|a| &**a)).collect::<Vec<_>>().join(" ")
    }
    /// All its tests in one.
    fn all(&self, names: Vec<String>) -> Test<'_> {
        Test { of: self, id: self.id("(all together)"), what: What::Together(names), same: false, seconds: 0. }
    }
    fn one(&self, name: String) -> Test<'_> {
        Test { of: self, id: format!("{} {name}", self.bin), what: What::One(name), same: false, seconds: 0. }
    }
}

enum What {
    One(String),
    /// All tests of a program.
    Together(Vec<String>),
    /// A program without the usual test frame.
    Program,
}
struct Test<'a> {
    of: &'a Loaded<'a>,
    what: What,
    id: String,
    /// Would have been left out, without `--all`.
    same: bool,
    /// How long it took the last time.
    seconds: f32,
}
impl Test<'_> {
    fn now(&self) -> Now<'_> {
        self.of.now(matches!(self.what, What::Together(_)))
    }
    fn count(&self) -> usize {
        if let What::Together(names) = &self.what { names.len() } else { 1 }
    }
}

/// What is to run, and what is left out.
#[derive(Default)]
struct Plan<'a> {
    todo: Vec<Test<'a>>,
    left: usize,
    saved: f32,
    all: bool,
    why: bool,
}
impl<'a> Plan<'a> {
    fn add(&mut self, memory: &Memory, mut t: Test<'a>) {
        let known = memory.known(&t.id);
        let mut reasons: Vec<Option<String>> = known.iter().map(|k| memory.changed(&t.now(), k)).collect();
        let same = reasons.iter().position(|r| r.is_none());
        t.same = same.is_some();
        t.seconds = known.first().map_or(f32::MAX, |k| k.seconds);
        if let Some(i) = same.filter(|_| !self.all) {
            self.left += known[i].rows.iter().find_map(|r| r.0.strip_prefix("# ")).map_or(1, |n| n.parse().unwrap_or(1));
            self.saved += known[i].seconds;
            return;
        }
        if self.why {
            let why = match reasons.first_mut() {
                _ if t.same => "asked for by --all".into(),
                Some(why) => why.take().unwrap(),
                None => "did not pass here before, or can never be left out".to_string(),
            };
            println!("  {}: {why}", t.id);
        }
        self.todo.push(t);
    }
}

/// How a test ended.
enum How {
    /// And why it will run every time, if so.
    Passed(Option<String>),
    Red(Vec<u8>),
    /// These have to run by themselves.
    Apart,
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
    for to in [&joins, &mine] {
        if fs::read(to).ok().as_ref() != Some(&bytes) {
            if to == &joins {
                link_again(target); // what another version of this tool wrote beside a program counts no more
            }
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

/// Takes away the programs that have a list of parts beside them, with that list: cargo then links them anew.
fn link_again(folder: &Path) {
    for f in fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = f.path();
        if f.file_type().is_ok_and(|t| t.is_dir()) {
            link_again(&path);
        } else if path.extension().is_some_and(|e| e == "parts") && path.with_extension("").is_file() {
            let _ = fs::remove_file(path.with_extension(""));
            let _ = fs::remove_file(&path);
        }
    }
}

pub fn still(args: &[String]) -> ! {
    let (mut all, mut why, mut each, mut forget) = (false, false, false, false);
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
            "--each" => {
                each = true;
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
    about.args(rest.iter().filter(|a| a.starts_with("--manifest-path=")));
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
    if rest.iter().any(|a| a == "__ready") {
        exit(0); // only put in its place: for whoever names it as the wrapper in a `.cargo/config.toml`
    }

    // cargo builds, and calls `note` for each test program instead of running it
    let begun = Instant::now();
    if !rest.iter().any(|a| a == "--no-fail-fast") {
        rest.push("--no-fail-fast".into());
    }
    rest.extend(["--config".into(), runner(&me, list)]);
    let mut build = Command::new(&cargo);
    build.arg("test").args(&rest).args(&args[cut..]).env(WRAPPER, &me).env(NOTES, &notes);
    if let Some(theirs) = env::var_os(WRAPPER) {
        build.env(THEIRS, theirs);
    }
    let built = build.status();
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
    let mut plan = Plan { all, why, ..Default::default() };
    let mut failed = 0;
    let loaded: Vec<Loaded> = std::thread::scope(|s| programs.iter().map(|p| s.spawn(|| Loaded::new(p))).collect::<Vec<_>>().into_iter().map(|t| t.join().unwrap()).collect());
    // who is in them has to be asked only where something changed
    let ask = |l: &Loaded| {
        let same = || memory.known(&l.id("(all together)")).iter().any(|k| memory.changed(&l.now(true), k).is_none());
        (l.together.harness && (each || all || !same())).then(|| l.program.list())
    };
    let names: Vec<_> = std::thread::scope(|s| loaded.iter().map(|l| s.spawn(|| ask(l))).collect::<Vec<_>>().into_iter().map(|t| t.join().unwrap()).collect());
    for (l, names) in loaded.iter().zip(names) {
        match names {
            Some(Err(said)) => {
                failed += 1;
                println!("\n  FAILED {}: it does not start\n{said}", l.bin);
            }
            None if !l.together.harness => plan.add(&memory, Test { of: l, id: l.id("(all of it)"), what: What::Program, same: false, seconds: 0. }),
            None => plan.add(&memory, l.all(vec![])),
            Some(Ok(names)) if names.is_empty() => {}
            Some(Ok(names)) => {
                let slow = memory.known(&l.id("(all together)")).first().is_some_and(|k| k.seconds >= QUICK.as_secs_f32());
                if each || slow {
                    names.into_iter().for_each(|n| plan.add(&memory, l.one(n)));
                } else {
                    plan.add(&memory, l.all(names));
                }
            }
        }
    }
    let broken = failed;
    let count: usize = plan.todo.iter().map(Test::count).sum();
    let total = count + plan.left;
    println!("\nstill: {total} tests, {count} to run, {} unchanged ({:.1} s of work left out); built in {built:.1} s", plan.left, plan.saved);
    let (red, never) = (Mutex::new(vec![]), Mutex::new(vec![]));
    let mut todo = std::mem::take(&mut plan.todo);
    while !todo.is_empty() {
        todo.sort_by(|a, b| b.seconds.total_cmp(&a.seconds)); // the longest first
        let (queue, apart) = (Mutex::new(todo.into_iter()), Mutex::new(vec![]));
        std::thread::scope(|s| {
            for _ in 0..std::thread::available_parallelism().map_or(4, |n| n.get()) {
                s.spawn(|| {
                    loop {
                        let Some(t) = queue.lock().unwrap().next() else { return };
                        let clock = Instant::now();
                        match once(&t, &memory, &target) {
                            How::Passed(always) => {
                                if clock.elapsed().as_secs() >= 5 {
                                    println!("  passed after {:.0} s: {}", clock.elapsed().as_secs_f32(), t.id); // who waits wants to see that it goes on
                                }
                                never.lock().unwrap().extend(always.map(|why| (t.id.clone(), t.count(), why)));
                            }
                            How::Red(said) => {
                                println!("  red, and tried once more alone at the end: {}\n{}", t.id, String::from_utf8_lossy(&said));
                                match t.what {
                                    What::Together(_) => red.lock().unwrap().extend(failures(&said).into_iter().map(|n| (Test { same: t.same, ..t.of.one(n) }, true))),
                                    _ => red.lock().unwrap().push((t, false)),
                                }
                            }
                            How::Apart => apart.lock().unwrap().push(t),
                        }
                    }
                });
            }
        });
        for t in apart.into_inner().unwrap() {
            println!("  each by itself, for together they did not come to an end: {}", t.id);
            if let What::Together(names) = t.what {
                names.into_iter().for_each(|n| plan.add(&memory, t.of.one(n)));
            }
        }
        todo = std::mem::take(&mut plan.todo);
    }
    // what was red beside others is tried once more alone, and not looked at
    let mut sure = HashSet::new(); // programs whose tests ran together, with one that is red alone too: then the others are not tried
    for (t, together) in red.into_inner().unwrap() {
        let ok = !(together && sure.contains(&t.of.bin)) && plain(&t, &target).0;
        if !ok && together {
            sure.insert(&t.of.bin);
        }
        if ok {
            println!("  passed only when it ran alone: {}", t.id);
            continue;
        }
        failed += 1;
        println!("  FAILED {}", t.id);
        if t.same || memory.known(&t.id).iter().any(|k| memory.changed(&t.now(), k).is_none()) {
            println!(
                "  This one would have been left out: nothing it used the last time has changed. Either it leans on something that cannot be seen (the clock, chance), or cargo still is wrong."
            );
        }
    }
    let never = never.into_inner().unwrap();
    if !never.is_empty() {
        println!("still: {} passed but will run every time{}", never.iter().map(|n| n.1).sum::<usize>(), if why { ":" } else { " (--why says why)" });
        if why {
            never.iter().for_each(|(id, _, why)| println!("  {id}: {why}"))
        }
    }
    println!("still: {} passed or unchanged, {failed} failed, {:.1} s", total + broken - failed, begun.elapsed().as_secs_f32());
    exit(if failed > 0 { 101 } else { documentation });
}

/// The names that a program with the usual test frame ends with when tests are red.
fn failures(said: &[u8]) -> Vec<String> {
    let said = String::from_utf8_lossy(said).replace('\r', "");
    let Some((_, last)) = said.rsplit_once("\nfailures:\n").filter(|s| s.1.contains("\ntest result: FAILED")) else { return vec![] };
    let names: Vec<String> = last.lines().map_while(|l| l.strip_prefix("    ")).map(String::from).collect();
    // it says how many there are too: a list that is not whole is none
    if last.contains(&format!(" {} failed;", names.len())) { names } else { vec![] }
}

fn said_in(target: &Path, t: &Test) -> PathBuf {
    target.join("still").join(format!("said-{}-{}", std::process::id(), &crate::sum::Sum::of(t.id.as_bytes())[..16]))
}
fn prepared(t: &Test, said: &Path) -> Command {
    let mut c = t.of.program.command();
    match &t.what {
        What::One(name) => c.args([name, "--exact", "--nocapture", "--include-ignored"]),
        _ => c.args(&t.of.program.args),
    };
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
/// Runs a test, or all of a program, and looks.
fn once(t: &Test, memory: &Memory, target: &Path) -> How {
    let (now, said) = (t.now(), said_in(target, t));
    let mut c = prepared(t, &said);
    let (began, clock) = (SystemTime::now(), Instant::now());
    #[cfg(target_os = "linux")]
    let seen = crate::linux::run(&mut c, &t.of.program.exe, &now.parts.at, &now.parts.stops);
    #[cfg(windows)]
    let seen = crate::windows::run(&mut c, &t.of.program.exe, &now.parts.at);
    #[cfg(not(any(target_os = "linux", windows)))]
    let seen: std::io::Result<crate::follow::Seen> = Err(std::io::Error::other(format!("{c:?}")));
    let seconds = clock.elapsed().as_secs_f32();
    let text = fs::read(&said).unwrap_or_default();
    let _ = fs::remove_file(&said);
    if !seen.as_ref().is_ok_and(|s| s.ok) {
        memory.forget(&t.id, &now); // red once is reason enough to look again the next time
    }
    let (ok, text, learned) = match seen {
        Ok(seen) if seen.ok => (true, text, memory.learn(&seen, &now, if let What::One(name) = &t.what { Some(name) } else { None }, seconds, began)),
        Ok(_) => (false, text, Err(String::new())),
        // it cannot be followed here (a container that forbids it): then it only runs
        Err(e) => {
            let (ok, text) = plain(t, target);
            (ok, text, Err(format!("it cannot be followed here: {e}")))
        }
    };
    let mark = |seconds: f32, why: &str| memory.keep(&t.id, Known { seconds, rows: vec![(format!("! {}", why.replace('\n', " ")), String::new())] });
    if let What::Together(names) = &t.what {
        // where the tests are done this soon, the list of the program's parts takes longer to make
        let all = target.join("still").join(compile::BRIEF);
        let one = all.join(t.of.program.exe.file_name().unwrap_or_default());
        let _ = if ok && seconds < 0.15 { fs::create_dir_all(&all).and_then(|_| fs::write(one, "")) } else { fs::remove_file(one) };
        if ok {
            return match learned {
                Ok(mut known) => {
                    known.rows.push((format!("# {}", names.len()), "-".into()));
                    memory.keep(&t.id, known);
                    How::Passed(None)
                }
                Err(why) => {
                    mark(seconds, &why);
                    How::Passed(Some(why))
                }
            };
        }
        if seconds >= QUICK.as_secs_f32() {
            mark(seconds, "together its tests take long");
        }
        let red = failures(&text);
        let sure = !red.is_empty() && red.iter().all(|n| names.contains(n));
        if !sure {
            mark(QUICK.as_secs_f32(), "together its tests do not come to an end");
            return How::Apart;
        }
        return How::Red(text);
    }
    match learned {
        _ if !ok => How::Red(text),
        Ok(known) => {
            memory.keep(&t.id, known);
            How::Passed(None)
        }
        Err(why) => How::Passed(Some(why)),
    }
}
