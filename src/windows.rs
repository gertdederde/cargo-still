//! Follows a test on Windows from outside, as a debugger does. A stop (int3) stands on the first byte of each function; the first time somebody comes there it is noted, the byte is put
//! back, and from then on that function runs at full speed. The doors for files (ntdll) and for words of the environment (kernelbase) keep their stop.
use crate::follow::Seen;
use std::{
    collections::{BTreeSet, HashMap},
    ffi::c_void,
    fs,
    os::windows::process::CommandExt,
    path::Path,
    process::Command,
};
type H = *mut c_void;
#[link(name = "kernel32")]
unsafe extern "system" {
    fn WaitForDebugEvent(e: *mut Event, ms: u32) -> i32;
    fn ContinueDebugEvent(p: u32, t: u32, how: u32) -> i32;
    fn DebugActiveProcessStop(p: u32) -> i32;
    fn ReadProcessMemory(p: H, a: *const c_void, to: *mut c_void, n: usize, did: *mut usize) -> i32;
    fn WriteProcessMemory(p: H, a: *mut c_void, from: *const c_void, n: usize, did: *mut usize) -> i32;
    fn FlushInstructionCache(p: H, a: *const c_void, n: usize) -> i32;
    fn GetThreadContext(t: H, c: *mut Regs) -> i32;
    fn SetThreadContext(t: H, c: *const Regs) -> i32;
    fn SuspendThread(t: H) -> u32;
    fn ResumeThread(t: H) -> u32;
    fn CloseHandle(h: H) -> i32;
    fn GetCurrentProcess() -> H;
    fn DuplicateHandle(p: H, h: H, to: H, o: *mut H, access: u32, inherit: i32, how: u32) -> i32;
    fn GetFileType(h: H) -> u32;
    fn GetFinalPathNameByHandleW(h: H, to: *mut u16, n: u32, how: u32) -> u32;
    fn LoadLibraryA(n: *const u8) -> H;
    fn GetProcAddress(m: H, n: *const u8) -> *const c_void;
}
#[repr(C, align(16))]
struct Event([u8; 192]);
#[repr(C, align(16))]
struct Regs([u8; 1232]);
impl Event {
    fn n32(&self, a: usize) -> u32 {
        u32::from_le_bytes(self.0[a..a + 4].try_into().unwrap())
    }
    fn n64(&self, a: usize) -> u64 {
        u64::from_le_bytes(self.0[a..a + 8].try_into().unwrap())
    }
}
impl Regs {
    fn get(&self, a: usize) -> u64 {
        u64::from_le_bytes(self.0[a..a + 8].try_into().unwrap())
    }
    fn set(&mut self, a: usize, v: u64) {
        self.0[a..a + 8].copy_from_slice(&v.to_le_bytes());
    }
}
const RCX: usize = 0x80;
const RDX: usize = 0x88;
const RSP: usize = 0x98;
const R8: usize = 0xB8;
const RIP: usize = 0xF8;
const FLAGS: usize = 0x44;

/// The doors, and in which library they are: what a stop there means, the library, the name.
#[derive(Clone, Copy, PartialEq)]
enum Door {
    Create,
    Open,
    Asks,
    AsksByName,
    Word,
    WordA,
    AllWords,
}
const DOORS: [(Door, &str, &str); 12] = [
    (Door::Create, "ntdll.dll", "NtCreateFile\0"),
    (Door::Open, "ntdll.dll", "NtOpenFile\0"),
    (Door::Asks, "ntdll.dll", "NtQueryAttributesFile\0"),
    (Door::Asks, "ntdll.dll", "NtQueryFullAttributesFile\0"),
    (Door::AsksByName, "ntdll.dll", "NtQueryInformationByName\0"),
    (Door::Word, "kernelbase.dll", "GetEnvironmentVariableW\0"),
    (Door::WordA, "kernelbase.dll", "GetEnvironmentVariableA\0"),
    (Door::AllWords, "kernelbase.dll", "GetEnvironmentStringsW\0"),
    (Door::WordA, "msvcrt.dll", "getenv\0"),
    (Door::Word, "msvcrt.dll", "_wgetenv\0"),
    (Door::WordA, "ucrtbase.dll", "getenv\0"),
    (Door::Word, "ucrtbase.dll", "_wgetenv\0"),
];

struct Prog {
    h: H,
    base: u64,
    size: u64,
    ours: bool,
    was: HashMap<u64, (u8, usize)>,
    doors: HashMap<u64, (u8, Door)>,
    step: Option<(u32, u64)>,
}
impl Prog {
    fn read(&self, a: u64, n: usize) -> Option<Vec<u8>> {
        let mut o = vec![0u8; n];
        let mut did = 0;
        (unsafe { ReadProcessMemory(self.h, a as _, o.as_mut_ptr() as _, n, &mut did) } != 0 && did == n).then_some(o)
    }
    fn write(&self, a: u64, b: &[u8]) -> bool {
        let mut did = 0;
        unsafe {
            let ok = WriteProcessMemory(self.h, a as _, b.as_ptr() as _, b.len(), &mut did) != 0 && did == b.len();
            FlushInstructionCache(self.h, a as _, b.len());
            ok
        }
    }
    fn n64(&self, a: u64) -> Option<u64> {
        self.read(a, 8).map(|b| u64::from_le_bytes(b.try_into().unwrap()))
    }
    fn wide(&self, a: u64, n: Option<usize>) -> Option<String> {
        let mut o = vec![];
        if let Some(n) = n {
            o = self.read(a, n)?;
        } else {
            loop {
                let c = self.read(a + o.len() as u64, 2)?;
                if c == [0, 0] || o.len() > 65534 {
                    break;
                }
                o.extend(c);
            }
        }
        Some(String::from_utf16_lossy(&o.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect::<Vec<_>>()))
    }
    /// The path in an OBJECT_ATTRIBUTES: Ok(None) when it is no file of a disk.
    fn path(&self, at: u64) -> Option<Option<String>> {
        let b = self.read(at, 24)?;
        let n = |a: usize| u64::from_le_bytes(b[a..a + 8].try_into().unwrap());
        let (root, name) = (n(8), n(16));
        let mut s = String::new();
        if name != 0 {
            let u = self.read(name, 16)?;
            s = self.wide(u64::from_le_bytes(u[8..16].try_into().unwrap()), Some(u16::from_le_bytes([u[0], u[1]]) as usize))?;
        }
        if root != 0 {
            let mut h = std::ptr::null_mut();
            if unsafe { DuplicateHandle(self.h, root as _, GetCurrentProcess(), &mut h, 0, 0, 2) } == 0 {
                return None;
            }
            // the console and pipes are opened below a handle of their own: no files
            if matches!(unsafe { GetFileType(h) }, 2 | 3) {
                unsafe {
                    CloseHandle(h);
                }
                return Some(None);
            }
            let d = name_of(h);
            unsafe {
                CloseHandle(h);
            }
            let d = d?;
            return Some(Some(if s.is_empty() { d } else { format!("{d}\\{s}") }));
        }
        let s = s.strip_prefix(r"\??\").or(s.strip_prefix(r"\\?\")).unwrap_or(&s).to_string();
        if s.as_bytes().get(1) == Some(&b':') && s.len() > 2 {
            return Some(Some(s));
        }
        if let Some(u) = s.strip_prefix(r"UNC\") {
            return Some(Some(format!(r"\\{u}")));
        }
        if s.starts_with(r"\Device\Harddisk") {
            return None;
        }
        Some(None)
    }
}
/// The path of an open file; none when it has none that begins with the letter of a disk.
fn name_of(h: H) -> Option<String> {
    let mut b = vec![0u16; 32768];
    let n = unsafe { GetFinalPathNameByHandleW(h, b.as_mut_ptr(), b.len() as u32, 0) } as usize;
    if n == 0 || n >= b.len() {
        return None;
    }
    let s = String::from_utf16_lossy(&b[..n]);
    Some(s.strip_prefix(r"\\?\").unwrap_or(&s).to_string())
}

/// Runs it to its end. `at`: where the functions of `exe` begin, sorted.
pub fn run(c: &mut Command, exe: &Path, at: &[u64]) -> std::io::Result<Seen> {
    let mut child = c.creation_flags(1 /* what it starts too */).env("_NO_DEBUG_HEAP", "1").spawn()?;
    let root = child.id();
    let same = |s: &str| fs::canonicalize(s).ok() == fs::canonicalize(exe).ok(); // and its memory is given out as it always is
    let mut seen = Seen { hit: vec![false; at.len()], ..Default::default() };
    let mut progs: HashMap<u32, Prog> = HashMap::new();
    let mut threads: HashMap<u32, (u32, H)> = HashMap::new();
    let mut begun: BTreeSet<u32> = BTreeSet::new();
    let mut e = Event([0; 192]);
    loop {
        if unsafe { WaitForDebugEvent(&mut e, u32::MAX) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let (code, pid, tid) = (e.n32(0), e.n32(4), e.n32(8));
        let mut how = 0x0001_0002; // go on
        match code {
            3 => {
                let (file, h, t, base) = (e.n64(16) as H, e.n64(24) as H, e.n64(32) as H, e.n64(40));
                let name = name_of(file);
                unsafe {
                    CloseHandle(file);
                }
                threads.insert(tid, (pid, t));
                let mut p = Prog { h, base, size: 0, ours: pid == root || name.as_deref().is_some_and(same), was: HashMap::new(), doors: HashMap::new(), step: None };
                if let Some(b) = p.read(base, 4096) {
                    let pe = u32::from_le_bytes(b[60..64].try_into().unwrap()) as usize;
                    if let Some(s) = b.get(pe + 80..pe + 84) {
                        p.size = u32::from_le_bytes(s.try_into().unwrap()) as u64;
                    }
                }
                if p.ours
                    && let (Some(a), Some(z)) = (at.first(), at.last())
                {
                    if let Some(mut b) = p.read(base + a, (z - a + 1) as usize) {
                        for (i, f) in at.iter().enumerate() {
                            let k = (f - a) as usize;
                            p.was.insert(base + f, (b[k], i));
                            b[k] = 0xCC;
                        }
                        if !p.write(base + a, &b) {
                            seen.lost("a program or library could not be read");
                        }
                    } else {
                        seen.lost("a program or library could not be read");
                    }
                } else if let Some(n) = name {
                    seen.row('x', &n);
                } else {
                    seen.lost("a program or library could not be read");
                }
                progs.insert(pid, p);
            }
            2 => {
                threads.insert(tid, (pid, e.n64(16) as H));
            }
            4 => {
                threads.remove(&tid);
                if let Some(p) = progs.get_mut(&pid)
                    && p.step.is_some_and(|s| s.0 == tid)
                {
                    p.step = None;
                    for (_, t) in threads.values().filter(|t| t.0 == pid) {
                        unsafe {
                            ResumeThread(*t);
                        }
                    }
                }
            }
            5 => {
                if pid == root {
                    seen.ok = e.n32(16) == 0;
                }
                progs.remove(&pid);
                threads.retain(|_, t| t.0 != pid);
                unsafe {
                    ContinueDebugEvent(pid, tid, how);
                }
                if pid == root || progs.is_empty() {
                    for p in progs.keys() {
                        seen.lost("it left a program running");
                        unsafe {
                            DebugActiveProcessStop(*p);
                        }
                    }
                    break;
                }
                continue;
            }
            6 => {
                let (file, base) = (e.n64(16) as H, e.n64(24));
                let name = if file.is_null() {
                    None
                } else {
                    let n = name_of(file);
                    unsafe {
                        CloseHandle(file);
                    }
                    n
                };
                if let Some(n) = name {
                    let last = n.rsplit('\\').next().unwrap().to_lowercase();
                    seen.row('x', &n);
                    let p = progs.get_mut(&pid).unwrap();
                    for (d, lib, f) in DOORS {
                        if lib == last {
                            unsafe {
                                let m = LoadLibraryA(format!("{lib}\0").as_ptr());
                                if m.is_null() {
                                    continue;
                                }
                                let f = GetProcAddress(m, f.as_ptr());
                                if f.is_null() {
                                    continue;
                                }
                                let a = base + (f as u64 - m as u64);
                                if p.doors.contains_key(&a) {
                                    continue;
                                }
                                match p.read(a, 1) {
                                    Some(b) if p.write(a, &[0xCC]) => {
                                        p.doors.insert(a, (b[0], d));
                                    }
                                    _ => {
                                        seen.lost("a program or library could not be read");
                                    }
                                }
                            }
                        }
                    }
                } else {
                    seen.lost("a program or library could not be read");
                }
            }
            1 => {
                let (what, addr) = (e.n32(16), e.n64(32));
                let p = progs.get_mut(&pid).unwrap();
                let t = threads.get(&tid).map(|t| t.1);
                how = 0x8001_0001; // not ours: its own business
                let mut r = Regs([0; 1232]);
                r.0[0x30..0x34].copy_from_slice(&0x10_0003u32.to_le_bytes());
                if what == 0x8000_0003
                    && let Some(&(b, i)) = p.was.get(&addr)
                    && let Some(t) = t
                {
                    // 2 threads may stand at the same stop: the second only goes back to it
                    if p.read(addr, 1) == Some(vec![0xCC]) && !p.write(addr, &[b]) {
                        seen.lost("a stop could not be taken away");
                    }
                    seen.hit[i] = true;
                    unsafe {
                        GetThreadContext(t, &mut r);
                        r.set(RIP, addr);
                        SetThreadContext(t, &r);
                    }
                    how = 0x0001_0002;
                } else if what == 0x8000_0003
                    && let Some(&(b, d)) = p.doors.get(&addr)
                    && let Some(t) = t
                {
                    unsafe {
                        GetThreadContext(t, &mut r);
                    }
                    asked(p, d, &r, &mut seen);
                    // over it: its own byte back, 1 step with nobody else walking, the stop again
                    p.write(addr, &[b]);
                    p.step = Some((tid, addr));
                    for (k, (q, o)) in &threads {
                        if *q == pid && *k != tid {
                            unsafe {
                                SuspendThread(*o);
                            }
                        }
                    }
                    r.set(RIP, addr);
                    r.0[FLAGS + 1] |= 1;
                    unsafe {
                        SetThreadContext(t, &r);
                    }
                    how = 0x0001_0002;
                } else if what == 0x8000_0004 && p.step.is_some_and(|s| s.0 == tid) {
                    let a = p.step.take().unwrap().1;
                    p.write(a, &[0xCC]);
                    for (k, (q, o)) in &threads {
                        if *q == pid && *k != tid {
                            unsafe {
                                ResumeThread(*o);
                            }
                        }
                    }
                    how = 0x0001_0002;
                } else if what == 0x8000_0003 && begun.insert(pid) {
                    how = 0x0001_0002;
                }
            } // the system's own, once, when all is loaded
            _ => {}
        }
        unsafe {
            ContinueDebugEvent(pid, tid, how);
        }
    }
    let _ = child.wait();
    Ok(seen)
}
/// What goes through a door.
fn asked(p: &Prog, d: Door, r: &Regs, seen: &mut Seen) {
    let row: Option<Option<(char, String)>> = (|| {
        Some(match d {
            Door::Create | Door::Open => {
                let access = r.get(RDX) as u32;
                let stack = |n: u64| p.n64(r.get(RSP) + n).map(|v| v as u32);
                let (kind, more) = if d == Door::Create { (stack(0x40)?, stack(0x48)?) } else { (1, stack(0x30)?) };
                let Some(n) = p.path(r.get(R8))? else { return Some(None) };
                let there = std::path::Path::new(&n).exists();
                let k = if there && kind == 2 {
                    's' // it asks for a new one, and will hear that there is one
                } else if there && matches!(kind, 1 | 3) && access & 0x5000_0006 != 0 {
                    'W'
                } else if access & 0x5001_0116 != 0 || kind != 1 || more & 0x1000 != 0 {
                    if there { 'w' } else { 'n' }
                } else if access & 0x8200_0001 == 0 {
                    's'
                } else if more & 1 != 0 {
                    'l'
                } else {
                    'r'
                };
                Some((k, n))
            }
            Door::Asks | Door::AsksByName => match p.path(r.get(RCX))? {
                Some(n) => Some(('s', n)),
                None => None,
            },
            Door::Word => Some(('e', p.wide(r.get(RCX), None)?)),
            Door::WordA => {
                let mut s = vec![];
                loop {
                    let c = p.read(r.get(RCX) + s.len() as u64, 1)?[0];
                    if c == 0 || s.len() > 32766 {
                        break;
                    }
                    s.push(c);
                }
                Some(('e', String::from_utf8_lossy(&s).into_owned()))
            }
            Door::AllWords => {
                let back = p.n64(r.get(RSP))?;
                if (p.base..p.base + p.size).contains(&back) { Some(('a', String::new())) } else { None }
            } // only when the program itself wants them all; the system does at each start
        })
    })();
    match row {
        Some(Some((k, what))) => seen.row(k, &what),
        Some(None) => {}
        None => seen.lost("a path could not be read"),
    }
}
