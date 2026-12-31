//! What is known of each test that passed: everything it used, with a fingerprint of each. A test is left out only when all of them are the same now.
use crate::follow::{Seen, Words};
use crate::parts::Parts;
use crate::sum::Sum;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;
use std::{env, ffi::OsStr, ffi::OsString, fs};

/// A test program as it is now.
pub struct Now<'a> {
    pub parts: &'a Parts,
    pub whole: &'a str,
    pub environment: &'a [(OsString, OsString)],
}

/// One time that a test passed.
pub struct Known {
    pub seconds: f32,
    /// `kind what`, and its fingerprint. Beside them `# 12`: how many tests ran together; `! why`: this time does not count.
    pub rows: Vec<(String, String)>,
}

pub struct Memory {
    at: PathBuf,
    /// Stands as `~` in a row, so that a copy of the project in another folder knows the same.
    root: String,
    target: String,
    temp: Vec<String>,
    /// What was read before, with the state of the file at that moment.
    files: Mutex<HashMap<String, (State, String)>>,
}

/// A path as it stands in a row.
fn tidy(path: &str) -> String {
    let path = if cfg!(windows) { path.trim_start_matches(r"\\?\").replace('\\', "/").to_lowercase() } else { path.to_string() };
    let mut out: Vec<&str> = vec![];
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => drop(out.pop()),
            part => out.push(part),
        }
    }
    let rooted = !cfg!(windows) || !out.first().is_some_and(|d| d.ends_with(':'));
    format!("{}{}", if rooted { "/" } else { "" }, out.join("/"))
}
fn inside(path: &str, folder: &str) -> bool {
    path.strip_prefix(folder).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

impl Memory {
    pub fn new(root: &Path, target: &Path) -> Memory {
        let at = target.join("still").join("passed");
        let _ = fs::create_dir_all(&at);
        let temp = [env::temp_dir(), "/tmp".into(), "/var/tmp".into(), "/dev/shm".into()];
        Memory {
            at,
            root: tidy(&root.to_string_lossy()),
            target: tidy(&target.to_string_lossy()),
            temp: temp.iter().map(|t| tidy(&t.to_string_lossy())).collect(),
            files: Mutex::default(),
        }
    }

    fn file(&self, test: &str) -> PathBuf {
        self.at.join(&Sum::of(test.as_bytes())[..24])
    }

    /// The last few times that it passed: other features, another branch.
    pub fn known(&self, test: &str) -> Vec<Known> {
        let all = fs::read_to_string(self.file(test)).unwrap_or_default();
        let one = |block: &str| {
            let mut lines = block.lines();
            let seconds = lines.next()?.parse().ok()?;
            Some(Known { seconds, rows: lines.filter_map(|l| l.split_once(' ')).map(|(s, r)| (r.to_string(), s.to_string())).collect() })
        };
        all.split("== ").skip(1).filter_map(one).collect()
    }

    /// It was red with everything as it is now: a time that it passed like this says nothing any more.
    pub fn forget(&self, test: &str, n: &Now) {
        let mut all = self.known(test);
        let before = all.len();
        all.retain(|k| self.changed(n, k).is_some());
        if all.len() < before {
            self.write(test, &all);
        }
    }

    pub fn keep(&self, test: &str, new: Known) {
        let mut all = self.known(test);
        all.retain(|k| k.rows != new.rows);
        all.insert(0, new);
        all.truncate(4);
        self.write(test, &all);
    }

    fn write(&self, test: &str, all: &[Known]) {
        let text: String = all.iter().map(|k| format!("== {:.3}\n{}", k.seconds, k.rows.iter().map(|(r, s)| format!("{s} {r}\n")).collect::<String>())).collect();
        let to = self.file(test);
        let part = to.with_extension(std::process::id().to_string());
        if fs::write(&part, format!("{test}\n{text}")).is_ok() {
            let _ = fs::rename(&part, to);
        }
    }

    /// Why it runs again; none when all is the same as when the test passed.
    pub fn changed(&self, n: &Now, k: &Known) -> Option<String> {
        k.rows.iter().find(|(row, was)| self.now(n, row).as_deref() != Some(was)).map(|(row, _)| {
            let what = match row.split_at(2) {
                ("! ", why) => return why.into(),
                ("u ", name) => match n.parts.long.get(name) {
                    Some(long) => format!("function {long}"),
                    None => "a function that is gone or has another name".into(),
                },
                ("p ", _) => "the program".into(),
                ("b ", _) => "what runs before main, or a library of the system".into(),
                ("e ", name) => format!("environment variable {name}"),
                ("a ", _) => "the environment".into(),
                ("t ", _) => "how the test is described".into(),
                ("c ", _) => "the processor".into(),
                ("n ", _) => "how it is started".into(),
                (_, path) => format!("file {}", self.full(path)),
            };
            what + " changed"
        })
    }

    /// What a row stands for now.
    fn now(&self, n: &Now, row: &str) -> Option<String> {
        let (kind, what) = row.split_at(2);
        match kind {
            "u " => n.parts.sums.get(what).cloned(),
            "p " => Some(n.whole.into()),
            "b " => {
                // the words that the system's loader follows before anything of the program runs
                let mut words: Vec<String> = n
                    .environment
                    .iter()
                    .filter(|e| e.0.to_string_lossy().starts_with("LD_") || e.0 == "GLIBC_TUNABLES")
                    .map(|e| format!("{e:?}").replace(&self.root, "~"))
                    .collect();
                words.sort();
                Some(Sum::of((n.parts.always.clone() + &words.concat()).as_bytes()))
            }
            "e " => Some(Sum::of(format!("{:?}", n.environment.iter().find(|e| same_word(&e.0, what)).map(|e| e.1.to_string_lossy().replace(&self.root, "~"))).as_bytes())),
            "a " => Some(self.all_words(n)),
            "t " => Some(n.parts.tests.get(what).cloned().unwrap_or(n.whole.into())),
            "c " => Some(processor()),
            "# " => Some("-".into()),
            "! " => None,
            _ => {
                let path = PathBuf::from(self.full(what));
                if kind != "r " && kind != "x " {
                    return Some(stands(kind, &path));
                }
                let state = state(&path);
                if let Some((was, s)) = self.files.lock().unwrap().get(row)
                    && *was == state
                {
                    return Some(s.clone());
                }
                let mut s = stands(kind, &path);
                if kind == "x "
                    && let Ok(parts) = fs::read_to_string(self.at.with_file_name(crate::compile::STARTED).join(&s))
                {
                    s = parts; // one of ours: where its functions lie does not count
                }
                self.files.lock().unwrap().insert(row.into(), (state, s.clone()));
                Some(s)
            }
        }
    }

    /// A row's path, written out.
    fn full(&self, row: &str) -> String {
        match row.strip_prefix('~') {
            Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("{}{rest}", self.root),
            _ => row.into(),
        }
    }

    fn all_words(&self, n: &Now) -> String {
        let moment = ["_", "SHLVL", "OLDPWD"];
        let mut all: Vec<String> = n.environment.iter().filter(|v| !moment.iter().any(|m| v.0 == *m)).map(|v| format!("{v:?}").replace(&self.root, "~")).collect();
        all.sort();
        Sum::of(all.concat().as_bytes())
    }

    fn row(&self, kind: char, path: &str) -> String {
        match path.strip_prefix(&self.root) {
            Some(rest) if inside(path, &self.root) => format!("{kind} ~{rest}"),
            _ => format!("{kind} {path}"),
        }
    }

    /// Makes what was seen into rows, or says why this test can never be left out.
    pub fn learn(&self, seen: &Seen, n: &Now, test: Option<&str>, seconds: f32, began: SystemTime) -> Result<Known, String> {
        if let Some(why) = seen.lost {
            return Err(why.into());
        }
        let mut rows: BTreeSet<String> = ["b ".to_string(), "c ".into()].into();
        for name in seen.hit.iter().zip(&n.parts.names).filter(|h| *h.0).map(|h| h.1) {
            if !n.parts.together {
                rows.insert(format!("u {name}"));
            }
            // all of the environment at once
            if n.parts.long.get(name).is_some_and(|n| n.contains(crate::parts::ALL_WORDS)) {
                rows.insert("a ".into());
            }
        }
        if n.parts.together && !seen.hit.iter().any(|h| *h) {
            return Err("its start was not seen".into());
        }
        if n.parts.together || seen.hit.iter().all(|h| !h) {
            rows.insert("p ".into()); // no function was seen: then the whole program counts
            if n.parts.at.is_empty() {
                rows.insert("a ".into()); // nor whether it asks for all words
            }
        }
        rows.extend(test.map(|t| format!("t {t}")));
        // with the standard library beside the program, who asks for all words at once is not seen
        if seen.words == Words::Unseen || seen.rows.iter().any(|r| r.0 == 'x' && r.1.contains("libstd-")) {
            rows.insert("a ".into());
        }
        // Windows opens a program and looks at it before it starts: that is no reading
        let started: HashSet<String> = seen.rows.iter().filter(|r| cfg!(windows) && r.0 == 'x').map(|r| tidy(&r.1)).collect();
        let (mut made, mut read): (HashSet<String>, BTreeSet<String>) = Default::default();
        let within = |path: &str, folders: &HashSet<String>| Path::new(path).ancestors().any(|a| a.to_str().is_some_and(|a| folders.contains(a)));
        for (kind, what) in &seen.rows {
            if matches!(kind, 'e' | 'a') {
                rows.insert(format!("{kind} {what}"));
                continue;
            }
            let path = tidy(&real(what));
            if matches!(kind, 'r' | 's') && started.contains(&path) {
                continue;
            }
            // what the system tells about itself and its devices is no file
            if ["/proc", "/sys", "/dev"].iter().any(|d| inside(&path, d)) && !inside(&path, "/dev/shm") || path.contains("/pipe:") || within(&path, &made) {
                continue;
            }
            if matches!(kind, 'n' | 'w' | 'W') {
                // nothing can be made in a folder that is not there
                if let Some(folder) = Path::new(&path).parent().filter(|f| *kind == 'n' && !f.exists()) {
                    rows.insert(self.row('h', &folder.to_string_lossy().replace('\\', "/")));
                    continue;
                }
                // a folder of the system for things of the moment; unless the project itself lies there
                let temporary = self.temp.iter().any(|t| inside(&path, t)) && !inside(&path, &self.root);
                if !temporary && !inside(&path, &self.target) {
                    return Err(format!("it changes {path}"));
                }
                if *kind != 'n' && (read.contains(&path) || read.range(format!("{path}/")..).next().is_some_and(|r| inside(r, &path))) {
                    return Err(format!("it reads and then changes {path}"));
                }
                if *kind == 'W' {
                    return Err(format!("it changes {path}, which was there before"));
                }
                // what works once need not work twice
                let there = fs::symlink_metadata(&path).is_ok();
                if there == (*kind == 'n') {
                    return Err(format!("it {} {path}", if there { "leaves something behind that was not there:" } else { "takes away" }));
                }
                rows.insert(self.row('h', &path));
                made.insert(path);
                continue;
            }
            if changed_since(Path::new(&path), *kind == 'l', began) || seen.there.contains(what) && fs::symlink_metadata(&path).is_err() {
                return Err(format!("{path} was changed while it ran"));
            }
            rows.insert(self.row(*kind, &path));
            read.insert(path);
        }
        let rows = rows.into_iter().map(|r| self.now(n, &r).map(|s| (r, s))).collect::<Option<Vec<_>>>().ok_or("a function has no fingerprint")?;
        Ok(Known { seconds, rows })
    }
}

/// Windows takes `..` away by the text; elsewhere `link/..` is the folder that the link leads to.
fn real(path: &str) -> String {
    match path.rfind("/..") {
        Some(i) if !cfg!(windows) => fs::canonicalize(&path[..i + 3]).map_or(path.into(), |p| format!("{}{}", p.display(), &path[i + 3..])),
        _ => path.into(),
    }
}

/// Which file it is, how long, and when it last changed.
type State = Option<(u64, u64, SystemTime, SystemTime)>;
fn state(path: &Path) -> State {
    let m = fs::metadata(path).ok()?;
    let when = m.modified().ok()?;
    #[cfg(unix)]
    let (number, also) = {
        use std::os::unix::fs::MetadataExt;
        (m.ino(), SystemTime::UNIX_EPOCH + std::time::Duration::new(m.ctime().max(0) as u64, m.ctime_nsec() as u32))
    };
    #[cfg(not(unix))]
    let (number, also) = (0, m.created().unwrap_or(when));
    Some((number, m.len(), when, also))
}

/// Was it made or changed after that moment? Of a folder that was only looked at, no more counts than that it is one.
fn changed_since(path: &Path, listed: bool, began: SystemTime) -> bool {
    let began = began - std::time::Duration::from_millis(20); // the clock of a file system runs in steps
    match state(path) {
        Some((_, _, when, also)) => (listed || !path.is_dir()) && (when >= began || also >= began),
        None => false,
    }
}

/// What stands at a path: its content, who lies in it, where it points, or only whether it is there, how long it is and what may be done with it.
fn stands(kind: &str, path: &Path) -> String {
    let mut h = Sum::new();
    match kind {
        "r " => match fs::metadata(path) {
            Ok(m) if m.is_dir() => h.num(1),
            Ok(_) => match fs::read(path) {
                Ok(b) => h.put(&b),
                Err(_) => h.num(2),
            },
            Err(_) => h.num(0),
        },
        "x " => return crate::image::as_it_runs(path).unwrap_or_else(|| stands("r ", path)),
        "h " => h.num(fs::symlink_metadata(path).is_ok() as u64),
        "l " => {
            let mut names: Vec<_> = fs::read_dir(path).into_iter().flatten().flatten().map(|f| (f.file_name(), f.file_type().is_ok_and(|t| t.is_dir()))).collect();
            names.sort();
            names.iter().for_each(|n| h.put(format!("{n:?}").as_bytes()));
        }
        "k " => h.put(format!("{:?}", fs::read_link(path).ok()).as_bytes()),
        _ => {
            h.num(fs::symlink_metadata(path).is_ok_and(|m| m.is_symlink()) as u64);
            match fs::metadata(path) {
                Ok(m) => {
                    #[cfg(unix)]
                    h.num(std::os::unix::fs::MetadataExt::mode(&m) as u64);
                    #[cfg(not(unix))]
                    h.num(m.permissions().readonly() as u64);
                    h.num(if m.is_dir() {
                        1
                    } else if kind == "g " {
                        2
                    } else {
                        m.len() + 2
                    })
                }
                Err(_) => h.num(0),
            }
        }
    }
    h.end()
}

/// On Windows large and small letters are the same in a name.
fn same_word(a: &OsStr, b: &str) -> bool {
    if cfg!(windows) { a.to_string_lossy().eq_ignore_ascii_case(b) } else { a == b }
}

/// Libraries choose how they count by what the processor can do.
fn processor() -> String {
    #[allow(unused_mut)]
    let mut can = vec![std::thread::available_parallelism().map_or(1, |n| n.get())];
    #[cfg(target_arch = "x86_64")]
    can.extend(
        [
            std::is_x86_feature_detected!("sse4.2"),
            std::is_x86_feature_detected!("avx"),
            std::is_x86_feature_detected!("avx2"),
            std::is_x86_feature_detected!("fma"),
            std::is_x86_feature_detected!("avx512f"),
            std::is_x86_feature_detected!("aes"),
            std::is_x86_feature_detected!("sha"),
        ]
        .map(|b| b as usize),
    );
    Sum::of(format!("{can:?}").as_bytes())
}
