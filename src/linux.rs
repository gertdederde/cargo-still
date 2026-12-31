//! Follows a test on Linux from outside, as a debugger does. A stop (int3) stands on the first byte of each function; the first time somebody comes there it is noted, the byte is put
//! back, and from then on that function runs at full speed. System calls that open, look at, list or change files are seen through a seccomp filter; all others are not slowed. Being
//! outside, it also sees programs that talk to the system without the C library, and what a test starts.
use crate::follow::{Seen, Words};
use crate::image::{n16, n32, n64, text};
use std::collections::{HashMap, HashSet};
use std::os::unix::{fs::FileExt, process::CommandExt};
use std::{ffi::c_long, fs, io, path::Path, process::Command, sync::Arc, sync::Mutex};

unsafe extern "C" {
    fn ptrace(what: c_long, pid: i32, a: *mut u8, b: *mut u8) -> c_long;
    fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
    fn prctl(what: i32, a: usize, b: usize, c: usize, d: usize) -> i32;
    fn kill(pid: i32, signal: i32) -> i32;
}
const TRACEME: c_long = 0;
const CONT: c_long = 7;
const GETREGS: c_long = 12;
const SETREGS: c_long = 13;
const SETOPTIONS: c_long = 0x4200;
const TRAP: i32 = 5;
const STOP: i32 = 19;

/// The registers of a stopped thread (`user_regs_struct`).
type Regs = [u64; 27];
const R10: usize = 7;
const RDX: usize = 12;
const RSI: usize = 13;
const RDI: usize = 14;
const NUMBER: usize = 15;
const RIP: usize = 16;
const RSP: usize = 19;

#[repr(C)]
struct Rule {
    code: u16,
    yes: u8,
    no: u8,
    k: u32,
}
#[repr(C)]
struct Filter {
    len: u16,
    rules: *const Rule,
}

/// What a watched call means: the letter of its row, and which arguments hold the folder and the path (-1: relative to where the program stands).
const WATCHED: &[(u32, char, i8, u8)] = &[
    (2, 'o', -1, 0),
    (59, 'g', -1, 0),
    (80, 's', -1, 0),
    (86, 'r', -1, 0),
    (265, 'r', 0, 1),
    (259, 'w', 0, 1),
    (49, 'b', 0, 0),
    (322, 'g', 0, 1),
    (257, 'o', 0, 1),
    (437, 'O', 0, 1),
    (85, 'w', -1, 0),
    (4, 's', -1, 0),
    (6, 's', -1, 0),
    (262, 's', 0, 1),
    (332, 's', 0, 1),
    (21, 's', -1, 0),
    (269, 's', 0, 1),
    (439, 's', 0, 1),
    (89, 'k', -1, 0),
    (267, 'k', 0, 1),
    (78, 'l', 0, 9),
    (217, 'l', 0, 9),
    (87, 'w', -1, 0),
    (263, 'w', 0, 1),
    (82, 'w', -1, 0),
    (82, 'w', -1, 1),
    (264, 'w', 0, 1),
    (264, 'w', 2, 3),
    (316, 'w', 0, 1),
    (316, 'w', 2, 3),
    (83, 'w', -1, 0),
    (258, 'w', 0, 1),
    (84, 'w', -1, 0),
    (88, 'w', -1, 1),
    (266, 'w', 1, 2),
    (86, 'w', -1, 1),
    (265, 'w', 2, 3),
    (76, 'w', -1, 0),
    (90, 'w', -1, 0),
    (268, 'w', 0, 1),
    (280, 'w', 0, 1),
    (133, 'w', -1, 0),
    (42, 'c', 0, 0),
    (425, '?', 0, 0),
];

fn regs(pid: i32) -> Option<Regs> {
    let mut r = [0u64; 27];
    (unsafe { ptrace(GETREGS, pid, std::ptr::null_mut(), r.as_mut_ptr() as _) } == 0).then_some(r)
}

/// The code of a program with a stop on each function, and what stood there: the same for all its tests.
#[derive(Default)]
pub struct Stops {
    code: Arc<[u8]>,
    was: Arc<[u8]>,
}

struct Program {
    memory: fs::File,
    /// Where it is loaded, when it is the test itself.
    base: Option<u64>,
    /// Where the C library's `getenv` begins, with the number of bytes its first instruction has.
    words: Vec<(u64, u8)>,
    looked: bool,
}
impl Program {
    fn open(pid: i32) -> io::Result<Program> {
        Ok(Program { memory: fs::OpenOptions::new().read(true).write(true).open(format!("/proc/{pid}/mem"))?, base: None, words: vec![], looked: false })
    }
    fn text(&self, at: u64) -> Option<String> {
        let mut out = vec![];
        while out.len() < 1 << 16 {
            let mut b = [0u8; 256];
            let from = at + out.len() as u64;
            let n = self.memory.read_at(&mut b[..256 - (from % 256) as usize], from).ok()?;
            if let Some(z) = b[..n].iter().position(|c| *c == 0) {
                out.extend(&b[..z]);
                return Some(String::from_utf8_lossy(&out).into_owned());
            }
            out.extend(&b[..n]);
        }
        None
    }
    /// Lays a stop on every function.
    fn lay(&self, base: u64, at: &[u64], stops: &Mutex<Stops>) -> io::Result<()> {
        let (Some(first), Some(last)) = (at.first(), at.last()) else { return Ok(()) };
        let mut stops = stops.lock().unwrap();
        if stops.code.is_empty() {
            let mut code = vec![0u8; (last - first + 1) as usize];
            self.memory.read_exact_at(&mut code, base + first)?;
            stops.was = at.iter().map(|a| code[(a - first) as usize]).collect::<Vec<_>>().into();
            at.iter().for_each(|a| code[(a - first) as usize] = 0xCC);
            stops.code = code.into();
        }
        let code = stops.code.clone();
        drop(stops);
        self.memory.write_all_at(&code, base + first)
    }
    /// Lays stops on `getenv`, once the C library is there. Only where its first instruction is one that is easily done by hand.
    fn lay_words(&mut self, pid: i32) -> Option<()> {
        self.looked = true;
        let maps = fs::read_to_string(format!("/proc/{pid}/maps")).ok()?;
        let row = maps.lines().find(|l| {
            l.split_whitespace().nth(2) == Some("00000000") && l.rsplit('/').next().is_some_and(|n| n.starts_with("libc.so") || n.starts_with("libc-") || n.starts_with("ld-musl"))
        })?;
        let base = u64::from_str_radix(row.split('-').next()?, 16).ok()?;
        let lib = fs::read(&row[row.find('/')?..]).ok()?;
        let sections = n64(&lib, 40) as usize;
        for h in (0..n16(&lib, 60)).map(|i| sections + i * 64).filter(|&h| n32(&lib, h + 4) == 11) {
            let names = n64(&lib, sections + n32(&lib, h + 40) as usize * 64 + 24) as usize;
            let (at, len) = (n64(&lib, h + 24) as usize, n64(&lib, h + 32) as usize);
            for s in (at..at + len).step_by(24) {
                if n64(&lib, s + 8) == 0 || text(&lib, names + n32(&lib, s) as usize) != "getenv" {
                    continue;
                }
                let a = base + n64(&lib, s + 8);
                let mut b = [0u8; 4];
                self.memory.read_exact_at(&mut b, a).ok()?;
                let long = match b {
                    [0xF3, 0x0F, 0x1E, 0xFA] => 4,
                    [0x50..=0x57, ..] => 1,
                    [0x41, 0x50..=0x57, ..] => 2,
                    _ => return None,
                };
                if !self.words.iter().any(|w| w.0 == a) {
                    self.words.push((
                        a,
                        if long == 1 {
                            b[0]
                        } else if long == 2 {
                            b[1] | 0x80
                        } else {
                            0
                        },
                    ));
                    self.memory.write_all_at(&[0xCC], a).ok()?;
                }
            }
        }
        (!self.words.is_empty()).then_some(())
    }
    /// What the first instruction of `getenv` would have done.
    fn by_hand(&self, r: &mut Regs, at: u64, what: u8) {
        const PUSHED: [usize; 16] = [10, 11, 12, 5, 19, 4, 13, 14, 9, 8, 7, 6, 3, 2, 1, 0]; // rax rcx rdx rbx rsp rbp rsi rdi r8 to r15
        if what == 0 {
            r[RIP] = at + 4;
            return;
        }
        let far = what & 0x80 != 0;
        let value = r[PUSHED[(what & 7) as usize + if far { 8 } else { 0 }]];
        r[RSP] -= 8;
        let _ = self.memory.write_all_at(&value.to_le_bytes(), r[RSP]);
        r[RIP] = at + if far { 2 } else { 1 };
    }
}

/// Runs it to its end. `at`: where the functions of `exe` begin, sorted.
pub fn run(command: &mut Command, exe: &Path, at: &[u64], stops: &Mutex<Stops>) -> io::Result<Seen> {
    let mut rules = vec![
        Rule { code: 0x20, yes: 0, no: 0, k: 4 },
        Rule { code: 0x15, yes: 1, no: 0, k: 0xC000_003E },
        Rule { code: 0x06, yes: 0, no: 0, k: 0x7fff_0000 },
        Rule { code: 0x20, yes: 0, no: 0, k: 0 },
    ];
    // The first start is the test's own, before anybody can answer for it: it is known by the place where its path stands.
    let own = command.get_program().as_encoded_bytes().as_ptr() as u64;
    let jump = |k: u32, no: u8| Rule { code: 0x15, yes: 0, no, k };
    let (load, end) = (|k: u32| Rule { code: 0x20, yes: 0, no: 0, k }, |k: u32| Rule { code: 0x06, yes: 0, no: 0, k });
    rules.extend([jump(59, 6), load(16), jump(own as u32, 3), load(20), jump((own >> 32) as u32, 1), end(0x7fff_0000), end(0x7ff0_0000)]);
    for w in WATCHED {
        rules.extend([Rule { code: 0x15, yes: 0, no: 1, k: w.0 }, Rule { code: 0x06, yes: 0, no: 0, k: 0x7ff0_0000 }]);
    }
    rules.push(Rule { code: 0x06, yes: 0, no: 0, k: 0x7fff_0000 });
    unsafe {
        command.pre_exec(move || {
            let filter = Filter { len: rules.len() as u16, rules: rules.as_ptr() };
            let none = std::ptr::null_mut();
            if ptrace(TRACEME, 0, none, none) != 0 || prctl(38, 1, 0, 0, 0) != 0 || prctl(22, 2, &filter as *const Filter as usize, 0, 0) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = command.spawn()?;
    let root = child.id() as i32;
    let mut seen = Seen { hit: vec![false; at.len()], ..Default::default() };
    let mut was: Arc<[u8]> = Default::default();
    let mut programs: HashMap<i32, Program> = HashMap::new(); // by the number of the process
    let mut of: HashMap<i32, i32> = HashMap::new(); // which process a thread is of
    let mut fresh: HashSet<i32> = HashSet::new(); // announced, but not yet stopped for the first time
    let same = |pid: i32| {
        fs::metadata(format!("/proc/{pid}/exe")).ok().zip(fs::metadata(exe).ok()).is_some_and(|(a, b)| {
            use std::os::unix::fs::MetadataExt;
            (a.dev(), a.ino()) == (b.dev(), b.ino())
        })
    };
    let on = |pid: i32, signal: i32| unsafe { ptrace(CONT, pid, std::ptr::null_mut(), signal as usize as *mut u8) };
    loop {
        let mut status = 0;
        let pid = unsafe { waitpid(-1, &mut status, 0x4000_0000 | 0x2000_0000) }; // threads too, but only what this thread started
        if pid < 0 {
            if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted { continue } else { break }
        }
        if status & 0xff != 0x7f {
            if pid == root {
                seen.ok = status == 0;
                // what is still there when the test is done was left behind by it
                for p in programs.keys().filter(|p| **p != root) {
                    unsafe { kill(*p, 9) };
                    seen.lost("it left a program running");
                }
                break;
            }
            programs.remove(&pid);
            of.remove(&pid);
            continue;
        }
        let (signal, event) = (status >> 8 & 0xff, status >> 16);
        if pid == root && programs.is_empty() || event == 4 {
            // a new program begins
            unsafe { ptrace(SETOPTIONS, pid, std::ptr::null_mut(), (0x10_0000 | 0x80 | 0x10 | 8 | 4 | 2) as *mut u8) };
            let mut p = Program::open(pid)?;
            if same(pid) {
                let maps = fs::read_to_string(format!("/proc/{pid}/maps"))?;
                let name = fs::read_link(format!("/proc/{pid}/exe"))?;
                let row = maps.lines().find(|l| l.ends_with(&*name.to_string_lossy())).unwrap_or("0-");
                let mut head = [0; 64];
                let _ = fs::File::open(exe)?.read_at(&mut head, 0)?;
                let base = if n16(&head, 16) == 2 { 0 } else { u64::from_str_radix(row.split('-').next().unwrap(), 16).unwrap_or(0) };
                p.base = Some(base);
                p.lay(base, at, stops)?;
                was = stops.lock().unwrap().was.clone();
            } else if let Ok(name) = fs::read_link(format!("/proc/{pid}/exe")) {
                seen.row('x', &name.to_string_lossy());
                seen.words = Words::Unseen; // what it asks for is not seen: all words count
            }
            of.insert(pid, pid);
            programs.insert(pid, p);
            on(pid, 0);
            continue;
        }
        if signal == TRAP && matches!(event, 1..=3) {
            let mut new = 0u64;
            unsafe { ptrace(0x4201, pid, std::ptr::null_mut(), &mut new as *mut u64 as _) };
            let new = new as i32;
            if of.contains_key(&new) || fs::metadata(format!("/proc/{new}/exe")).is_err() {
                on(pid, 0);
                continue;
            }
            if event == 3 {
                of.insert(new, *of.get(&pid).unwrap_or(&pid));
            } else {
                of.insert(new, new);
                let mut p = Program::open(new)?;
                if let Some(q) = of.get(&pid).and_then(|p| programs.get(p)) {
                    (p.base, p.words, p.looked) = (q.base, q.words.clone(), q.looked);
                }
                programs.insert(new, p);
            }
            fresh.insert(new);
            on(pid, 0);
            continue;
        }
        if !of.contains_key(&pid) || signal == STOP && fresh.remove(&pid) {
            // the first stop of a new one; it can come before its announcement
            if !of.contains_key(&pid) {
                let group = fs::read_to_string(format!("/proc/{pid}/status"))
                    .ok()
                    .and_then(|s| s.lines().find_map(|l| l.strip_prefix("Tgid:")).and_then(|t| t.trim().parse().ok()))
                    .unwrap_or(pid);
                of.insert(pid, group);
                if group == pid && !programs.contains_key(&pid) {
                    let mut p = Program::open(pid)?;
                    if same(pid)
                        && let Some(q) = programs.get(&root)
                    {
                        (p.base, p.words, p.looked) = (q.base, q.words.clone(), q.looked);
                    }
                    programs.insert(pid, p);
                }
            }
            on(pid, 0);
            continue;
        }
        let Some(p) = programs.get_mut(&of[&pid]) else {
            on(pid, if signal == TRAP { 0 } else { signal });
            continue;
        };
        if signal == TRAP && event == 7 {
            if let Some(r) = regs(pid) {
                called(p, pid, &r, &mut seen)
            }
            on(pid, 0);
            continue;
        }
        if signal == TRAP
            && let Some(mut r) = regs(pid)
        {
            let a = r[RIP] - 1;
            if let Some(i) = p.base.and_then(|base| at.binary_search(&a.wrapping_sub(base)).ok()).filter(|i| *i < was.len()) {
                // two threads may stand here at once: the second only goes back
                if p.memory.write_all_at(&was[i..=i], a).is_err() {
                    seen.lost("a stop could not be taken away");
                }
                seen.hit[i] = true;
                if !p.looked && p.lay_words(pid).is_none() {
                    seen.words = Words::Unseen;
                }
                r[RIP] = a;
                unsafe { ptrace(SETREGS, pid, std::ptr::null_mut(), r.as_mut_ptr() as _) };
                on(pid, 0);
                continue;
            }
            if let Some(&(_, what)) = p.words.iter().find(|w| w.0 == a) {
                match p.text(r[RDI]) {
                    Some(name) => seen.row('e', &name),
                    None => seen.lost("a word of the environment could not be read"),
                }
                p.by_hand(&mut r, a, what);
                unsafe { ptrace(SETREGS, pid, std::ptr::null_mut(), r.as_mut_ptr() as _) };
                on(pid, 0);
                continue;
            }
        }
        on(pid, signal); // its own business
    }
    Ok(seen)
}

/// Notes what a watched system call is about to do.
fn called(p: &Program, pid: i32, r: &Regs, seen: &mut Seen) {
    let args = [r[RDI], r[RSI], r[RDX], r[R10]];
    let place = |folder: i8| {
        let link = if folder < 0 || args[folder as usize] as i32 == -100 { format!("/proc/{pid}/cwd") } else { format!("/proc/{pid}/fd/{}", args[folder as usize] as i32) };
        fs::read_link(link).ok().map(|p| p.to_string_lossy().into_owned())
    };
    for &(_, what, folder, path) in WATCHED.iter().filter(|w| w.0 as u64 == r[NUMBER]) {
        match what {
            '?' => return seen.lost("it uses io_uring"),
            'c' => {
                let mut b = [0u8; 24];
                let _ = p.memory.read_at(&mut b, args[1]);
                let here = match b[0] {
                    2 => b[4] == 127,
                    10 => b[8..23].iter().all(|x| *x == 0),
                    _ => true,
                };
                if !here {
                    seen.lost("it talks to another computer")
                }
                continue;
            }
            _ => {}
        }
        if what == 'b' {
            let mut b = [0u8; 2];
            let _ = p.memory.read_at(&mut b, args[1]);
            if b != [1, 0] {
                continue; // no socket that is a file
            }
        }
        let named = if what == 'b' {
            p.text(args[1] + 2)
        } else if path == 9 {
            Some(String::new())
        } else {
            p.text(args[path as usize])
        };
        let Some(named) = named else { continue }; // no path, and the call says so itself
        if named.is_empty() && path != 9 {
            continue; // about a file that is open already
        }
        let full = if named.starts_with('/') { Some(named) } else { place(folder).map(|d| format!("{d}/{named}")) };
        let Some(full) = full else {
            seen.lost("a path could not be read");
            continue;
        };
        let what = match what {
            'o' | 'O' => {
                let mut b = args[path as usize + 1].to_le_bytes();
                if what == 'O' {
                    let _ = p.memory.read_at(&mut b, args[2]);
                }
                let how = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                if how & 0x43 == 0 {
                    'r'
                } else if how & 0x40_0000 != 0 {
                    's' // a file without a name, in this folder
                } else if how & 0x200 == 0 && Path::new(&full).exists() {
                    'W'
                } else {
                    'w'
                }
            }
            // it asks for a new folder, and will hear that there is one
            'w' if matches!(r[NUMBER], 83 | 258) && Path::new(&full).exists() => 's',
            w => w,
        };
        // the loader fetches the libraries before the first function
        let what = if what == 'r' && p.base.is_some() && !p.looked { 'x' } else { what };
        let there = std::fs::symlink_metadata(&full).is_ok();
        let what = match what {
            'w' | 'b' if !there => 'n',
            // moved from here, or changed in part
            'w' if matches!((r[NUMBER], path), (82, 0) | (264 | 316, 1) | (76 | 90 | 268, _)) => 'W',
            'b' => 'w',
            what => what,
        };
        // through a link: what it leads to counts too, also when the link was made by the test
        if matches!(what, 'r' | 's' | 'l')
            && let Ok(real) = fs::canonicalize(&full)
            && real.as_os_str() != full.as_str()
        {
            seen.row(what, &real.to_string_lossy());
        }
        if there {
            seen.there.insert(full.clone());
        }
        seen.row(what, &full);
    }
}
