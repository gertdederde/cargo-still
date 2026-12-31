//! Makes a small project, changes one thing at a time in it, and looks which tests run again. Everything the README promises.
use std::{env, fs, path::Path, process::Command};

const LIB: &str = r#"
const TABLE: [u64; 3] = [3, 5, 7];
pub fn twice(x: u64) -> u64 { x * 2 }
pub fn thrice(x: u64) -> u64 { x * 3 }
pub fn from_table(i: usize) -> u64 { TABLE[i] }
pub fn must(x: Option<u64>) -> u64 { x.expect("a number") }
#[cfg(test)]
mod tests {
    #[test] fn inside() { assert_eq!(super::twice(4), 8); }
}
"#;
// (a test in the first 3 rows of a file runs again when it moves: such a small number could mean something else)
const TESTS: &str = r#"


use small::*;
#[test] fn uses_twice() { assert_eq!(twice(2) % 2, 0); }
#[test] fn uses_thrice() { assert_eq!(thrice(2) % 3, 0); }
#[test] fn uses_table() { assert!(from_table(1) > 0); }
#[test] fn uses_file() { assert!(!std::fs::read_to_string("data.txt").unwrap().is_empty()); }
#[test] fn misses_file() { assert!(!std::path::Path::new("later.txt").is_dir()); }
#[test] fn lists_folder() { assert!(std::fs::read_dir("things").unwrap().count() > 0); }
#[test] fn uses_word() { let _ = std::env::var("SMALL_WORD"); }
#[test] fn writes_here() { std::fs::write("out.txt", "x").unwrap(); }
#[test] fn writes_elsewhere() { let p = std::env::temp_dir().join(format!("still-{}", std::process::id())); std::fs::write(&p, "x").unwrap(); std::fs::remove_file(p).unwrap(); }
#[test] fn threads() { let t: Vec<_> = (0..8).map(|i| std::thread::spawn(move || twice(i))).collect(); assert_eq!(t.into_iter().map(|t| t.join().unwrap()).sum::<u64>() % 2, 0); }
#[test] #[should_panic(expected = "a number")] fn panics() { must(None); }
#[test] fn starts_a_program() { assert!(std::process::Command::new(env!("CARGO_BIN_EXE_small")).status().unwrap().success()); }
#[test] #[ignore] fn ignored() { panic!(); }
"#;
const ALL: usize = 14;

struct Small(std::path::PathBuf);
impl Small {
    fn put(&self, file: &str, text: &str) {
        let to = self.0.join(file);
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::write(to, text).unwrap();
    }
    /// The names of the tests that ran, sorted, and all that was said.
    fn still(&self, args: &[&str], word: Option<&str>) -> (Vec<String>, String, bool) {
        let mut c = Command::new(env!("CARGO_BIN_EXE_cargo-still"));
        c.args(["still", "--why", "--tests"]).args(args).current_dir(&self.0).env_remove("CARGO_TARGET_DIR").env_remove("SMALL_WORD");
        if let Some(w) = word {
            c.env("SMALL_WORD", w);
        }
        let out = c.output().unwrap();
        let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        let before = said.split("\nstill: ").next().unwrap_or_default();
        let mut ran: Vec<String> = before.lines().filter_map(|l| l.strip_prefix("  small ")?.split_once(": ")).map(|(id, _)| id.split_once(' ').unwrap().1.to_string()).collect();
        ran.sort();
        (ran, said, out.status.success())
    }
    fn expect(&self, what: &str, tests: &[&str]) {
        let (ran, said, ok) = self.still(&[], None);
        let mut want: Vec<&str> = tests.iter().chain(&["writes_here"]).copied().collect(); // that one changes a file of the project: always
        want.sort();
        assert!(ok, "{what}: {said}");
        // on Windows a program is another file after each build, so these two can run more often than they have to; never less
        let ran: Vec<&String> = ran.iter().filter(|r| !cfg!(windows) || want.contains(&&***r) || !["starts_a_program", "(all of it)"].contains(&&***r)).collect();
        assert_eq!(ran, want, "{what}: {said}");
    }
}

#[test]
fn only_what_changed_runs_again() {
    let small = Small(Path::new(env!("CARGO_TARGET_TMPDIR")).join("small"));
    let _ = fs::remove_dir_all(&small.0);
    small.put("Cargo.toml", "[package]\nname = \"small\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[workspace]\n[[test]]\nname = \"own\"\nharness = false\n");
    small.put("src/lib.rs", LIB);
    small.put("src/main.rs", "fn main() { assert_eq!(small::thrice(1) % 3, 0); }\n");
    small.put("tests/all.rs", TESTS);
    small.put("tests/own.rs", "fn main() { assert_eq!(small::twice(1) % 2, 0); }\n");
    small.put("data.txt", "one");
    small.put("things/a.txt", "a");

    let (ran, said, ok) = small.still(&[], None);
    assert!(ok && ran.len() == ALL, "the first time: {said}");
    small.expect("nothing changed", &[]);

    let lib = format!("// a remark\n\n{LIB}\npub fn new_one(x: u64) -> u64 {{ x + 9 }}\n");
    small.put("src/lib.rs", &lib);
    small.expect("a remark and a new function", &["starts_a_program"]); // that program counts as a whole

    let lib = lib.replace("x * 2", "x * 4");
    small.put("src/lib.rs", &lib.replace("super::twice(4), 8", "super::twice(4), 16"));
    small.expect("a function", &["uses_twice", "threads", "tests::inside", "(all of it)"]);

    let lib = lib.replace("super::twice(4), 8", "super::twice(4), 16").replace("[3, 5, 7]", "[3, 6, 7]");
    small.put("src/lib.rs", &lib);
    small.expect("a table", &["uses_table"]);

    let lib = lib.replace("x * 3", "x * 6");
    small.put("src/lib.rs", &lib);
    small.expect("a function that is also in a program a test starts", &["uses_thrice", "starts_a_program"]);

    small.put("data.txt", "two");
    small.expect("a file", &["uses_file"]);
    small.put("later.txt", "now it is there");
    small.expect("a file that was not there", &["misses_file"]);
    small.put("things/b.txt", "b");
    small.expect("one more file in a folder", &["lists_folder"]);

    let (ran, said, _) = small.still(&[], Some("set"));
    assert!(ran.contains(&"uses_word".to_string()) && !ran.contains(&"uses_twice".to_string()), "a word of the environment: {said}");

    // a fault: found, and found again as long as it is there
    small.put("src/lib.rs", &lib.replace("x * 6", "x * 6 + 1"));
    for _ in 0..2 {
        let (ran, said, ok) = small.still(&[], None);
        assert!(!ok && said.contains("FAILED small all uses_thrice") && ran.contains(&"uses_thrice".to_string()), "a fault: {said}");
    }
    small.put("src/lib.rs", &lib);
    small.expect("the fault taken out", &[]);

    let more = TESTS
        .replace("#[should_panic(expected = \"a number\")]", "#[should_panic(expected = \"number\")]")
        .replace("use small::*;", "use small::*;\n#[test] fn a_new_one() {}\n\n");
    small.put("tests/all.rs", &more);
    small.expect("a new test above the others, and one that expects another text", &["a_new_one", "panics"]);

    let (_, said, ok) = small.still(&["--all"], None);
    assert!(ok && said.contains(&format!("{} to run", ALL + 1)), "all: {said}");
    let (ran, said, ok) = small.still(&["--test", "all", "--", "--ignored"], None);
    assert!(!ok && ran == ["(all of it) --ignored", "ignored"], "what is asked for by hand: {said}");
}

const ODD_LIB: &str = r#"
std::arch::global_asm!(".globl asm_answer", "asm_answer:", "mov eax, 41", "ret");
unsafe extern "C" { pub fn asm_answer() -> u32; }
pub static ENTRY: (&str, usize) = ("main.rs", 5);
#[inline(never)] pub fn entry() -> &'static (&'static str, usize) { &ENTRY }
#[cfg(target_os = "linux")]
pub mod plugins {
    #[used] #[unsafe(link_section = "plugins")] static A: u32 = 1;
    #[used] #[unsafe(link_section = "plugins")] static B: u32 = 2;
    unsafe extern "C" { #[link_name = "__start_plugins"] static S: u32; #[link_name = "__stop_plugins"] static E: u32; }
    pub fn all() -> &'static [u32] { unsafe { let (s, e) = (&raw const S, &raw const E); std::slice::from_raw_parts(s, e.offset_from(s) as usize) } }
}
"#;
const ODD_TESTS: &str = r#"
use std::{fs, process::Command};
#[test] fn asm() { assert_eq!(unsafe { odd::asm_answer() }, 41) }
#[test] fn entry() { assert_eq!(odd::entry().1, 5) }
#[test] fn child_word() { assert!(Command::new(env!("CARGO_BIN_EXE_odd")).status().unwrap().success()) }
#[test] fn made_before() { fs::create_dir_all("target/data").unwrap(); assert_eq!(fs::read_to_string("target/data/fix.txt").unwrap(), "good") }
#[test] fn temporary() { assert_eq!(fs::read_to_string(std::env::temp_dir().join("cargo-still-odd.txt")).unwrap(), "good") }
#[test] fn clock() { assert!(!fs::exists("/proc/self/cwd/late").unwrap_or(false)) }
#[cfg(target_os = "linux")] mod unix {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    #[test] fn plugins() { assert!(odd::plugins::all().iter().all(|x| *x < 10)) }
    #[test] fn may_run() { assert!(fs::metadata("run.sh").unwrap().permissions().mode() & 0o111 != 0) }
    #[test] fn is_link() { assert!(fs::symlink_metadata("link").unwrap().is_symlink()) }
    #[test] fn past_a_link() { assert_eq!(fs::read_to_string("folder/../d.txt").unwrap(), "good") }
    #[test] fn no_such_program() { if let Ok(s) = Command::new("cargo-still-odd").status() { assert!(s.success()) } }
}
"#;

/// Things that an earlier version left out though they were red.
#[test]
fn what_is_easily_missed() {
    let odd = Small(Path::new(env!("CARGO_TARGET_TMPDIR")).join("odd"));
    let _ = fs::remove_dir_all(&odd.0);
    let temporary = env::temp_dir().join("cargo-still-odd.txt");
    let lib = |a: &str, b: &str| odd.put("src/lib.rs", &ODD_LIB.replace(a, b));
    odd.put("Cargo.toml", "[package]\nname = \"odd\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[workspace]\n");
    odd.put("src/main.rs", "fn main() { if std::env::var(\"SMALL_WORD\").as_deref() == Ok(\"bad\") { std::process::exit(3) } }\n");
    odd.put("tests/all.rs", ODD_TESTS);
    odd.put("target/data/fix.txt", "good");
    odd.put("run.sh", "#!/bin/sh\nexit 1\n");
    odd.put("d.txt", "good");
    odd.put("bin/none", "");
    fs::write(&temporary, "good").unwrap();
    lib("", "");
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::{PermissionsExt, symlink};
        fs::set_permissions(odd.0.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
        odd.put("far/d.txt", "good");
        odd.put("far/in/x", "");
        symlink("far/in", odd.0.join("folder")).unwrap();
        symlink("x.txt", odd.0.join("link")).unwrap();
        odd.put("x.txt", "12345");
    }
    let good = |what: &str| {
        let (_, said, ok) = odd.still(&[], None);
        assert!(ok, "{what}: {said}");
    };
    let red = |test: &str, word: Option<&str>| {
        for _ in 0..2 {
            let (_, said, ok) = odd.still(&[], word);
            assert!(!ok && said.contains(&format!("FAILED odd all {test}\n")), "{test} must be red: {said}");
        }
    };
    good("at first");
    let (_, said, ok) = odd.still(&[], None);
    assert!(ok && said.contains(" 0 to run"), "nothing changed: {said}");

    lib("eax, 41", "eax, 42");
    red("asm", None);
    lib("\"main.rs\", 5", "\"main.rs\", 6");
    red("entry", None);
    lib("", "");
    red("child_word", Some("bad"));
    odd.put("target/data/fix.txt", "bad!");
    red("made_before", None);
    odd.put("target/data/fix.txt", "good");
    fs::write(&temporary, "bad!").unwrap();
    red("temporary", None);
    fs::write(&temporary, "good").unwrap();
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::{PermissionsExt, symlink};
        lib("B: u32 = 2;", "B: u32 = 200;");
        red("unix::plugins", None);
        lib("", "");
        fs::set_permissions(odd.0.join("run.sh"), fs::Permissions::from_mode(0o644)).unwrap();
        red("unix::may_run", None);
        fs::set_permissions(odd.0.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
        fs::remove_file(odd.0.join("link")).unwrap();
        odd.put("link", "12345");
        red("unix::is_link", None);
        fs::remove_file(odd.0.join("link")).unwrap();
        symlink("x.txt", odd.0.join("link")).unwrap();
        odd.put("far/d.txt", "bad!");
        red("unix::past_a_link", None);
        odd.put("far/d.txt", "good");
        // red though nothing that can be seen changed: found by --all, and from then on not left out
        odd.put("late", "");
        let (_, said, ok) = odd.still(&["--all"], None);
        assert!(!ok && said.contains("would have been left out"), "{said}");
        red("clock", None);
        fs::remove_file(odd.0.join("late")).unwrap();
    }
    good("all as it was");
    fs::remove_file(temporary).unwrap();

    // a program that does not even start
    odd.put("tests/all.rs", &(ODD_TESTS.to_string() + "#[cfg(target_os = \"linux\")] #[used] #[unsafe(link_section = \".init_array\")] static EARLY: extern \"C\" fn() = { extern \"C\" fn f() { std::process::abort() } f };\n#[cfg(windows)] #[used] #[unsafe(link_section = \".CRT$XCU\")] static EARLY: extern \"C\" fn() = { extern \"C\" fn f() { std::process::abort() } f };\n"));
    let (_, said, ok) = odd.still(&[], None);
    assert!(!ok && said.contains("does not start"), "a program that does not start: {said}");
}
