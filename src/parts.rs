//! What a test program is made of: each function, with a fingerprint that changes only when what the function does can have changed. It covers the bytes of the function and all data it
//! refers to, however deep: numbers, tables, texts. A call counts by the name of who is called; whether that one changed is his own fingerprint.
//!
//! One thing is left out on purpose: the row and column in a panic's `Location` (its file stays). A remark higher up in a file is no change of the program.
use crate::image::n64;
use crate::object::{Is, Kind, Object, Reloc, members};
use crate::sum::Sum;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::{fs, path::Path, path::PathBuf, sync::Mutex, sync::atomic::AtomicUsize, sync::atomic::Ordering};

/// Where in a mangled name the number of a crate stands, and the name of that crate: `Cs<number>_<length><name>`. The number changes with any line in the crate's `Cargo.toml`.
fn crates(name: &str) -> Vec<(usize, usize, &str)> {
    let (b, mut out, mut from) = (name.as_bytes(), vec![], 0);
    let run = |a: usize, f: &dyn Fn(&u8) -> bool| a + b.get(a..).unwrap_or_default().iter().take_while(|c| f(c)).count();
    while let Some(k) = name[from..].find("Cs") {
        let a = from + k + 2;
        from = a;
        let z = run(a, &u8::is_ascii_alphanumeric);
        if z == a || z - a > 12 || b.get(z) != Some(&b'_') {
            continue;
        }
        let digits = run(z + 1, &u8::is_ascii_digit);
        let Ok(len) = name[z + 1..digits].parse::<usize>() else { continue };
        let start = if b.get(digits) == Some(&b'_') { digits + 1 } else { digits };
        if let Some(krate) = start.checked_add(len).and_then(|end| name.get(start..end)) {
            out.push((a, z, krate));
        }
    }
    out
}

/// How many bytes of an instruction can follow the address that ends at `at + 4` in it. The bytes before it mostly allow one answer; where they allow more, all of them.
fn following(code: &[u8], at: usize) -> Vec<i64> {
    let b = |n: usize| if at >= n { code[at - n] } else { 0 };
    let (reg, op) = (b(1) >> 3 & 7, b(2));
    let shuffles = matches!(op, 0x70..=0x73 | 0xA4 | 0xAC | 0xBA | 0xC2 | 0xC4..=0xC6);
    let plain = match op {
        0x80 | 0x83 | 0xC0 | 0xC1 | 0x6B | 0xC6 => vec![1],
        0x81 | 0x69 | 0xC7 => vec![4, 2],
        0xF6 if reg < 2 => vec![1],
        0xF7 if reg < 2 => vec![4, 2],
        _ => vec![0],
    };
    let mut out = if b(3) == 0x0F {
        [vec![shuffles as i64], plain].concat()
    } else if b(4) == 0x0F && b(3) == 0x3A {
        vec![1]
    } else {
        plain
    };
    if b(4) == 0xC5 || b(5) == 0xC4 || b(6) == 0x62 {
        out.extend([0, 1]);
    }
    out.sort();
    out.dedup();
    out
}

/// How many bytes the instruction reads at that address: exact for plain sums on one number, else as many as there can be.
fn reads(code: &[u8], at: usize) -> usize {
    let b = |n: usize| if at >= n { code[at - n] } else { 0 };
    let one = matches!(b(2), 0x10 | 0x2A | 0x2C | 0x2D | 0x51 | 0x58..=0x5A | 0x5C..=0x5F | 0xC2);
    if b(3) != 0x0F || b(4) == 0xC5 || b(5) == 0xC4 || b(6) == 0x62 || b(7) == 0x62 {
        return 64;
    }
    match if b(4) & 0xF0 == 0x40 { b(5) } else { b(4) } {
        0xF3 if one => 4,
        0xF2 if one => 8,
        _ => 16,
    }
}

/// Does the same with each, on all processors, and keeps the order.
fn beside<T: Sync, R: Send>(all: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let hands = std::thread::available_parallelism().map_or(4, |n| n.get()).min(all.len());
    let mut done: Vec<(usize, R)> = std::thread::scope(|s| {
        let hand = || {
            let mut out = vec![];
            while let i = next.fetch_add(1, Ordering::Relaxed)
                && i < all.len()
            {
                out.push((i, work(&all[i])));
            }
            out
        };
        // data can refer to data very deep: this wants a large stack
        let hands: Vec<_> = (0..hands).filter_map(|_| std::thread::Builder::new().stack_size(1 << 30).spawn_scoped(s, hand).ok()).collect();
        hands.into_iter().flat_map(|h| h.join().unwrap()).collect()
    });
    done.sort_by_key(|d| d.0);
    done.into_iter().map(|d| d.1).collect()
}

/// A stretch of a section: object, section, from, to.
type Piece = (usize, usize, usize, usize);

struct Program {
    objects: Vec<Object>,
    /// Who carries a name that all objects can see: object, symbol.
    named: HashMap<String, (usize, usize)>,
    /// Names that more than one crate has (two versions of one library): there the number stays, or they would be taken for each other.
    twice: HashSet<String>,
    /// The rows of source files, as they are now.
    sources: Mutex<HashMap<String, Vec<String>>>,
}

impl Program {
    fn read(files: &[PathBuf]) -> Option<Program> {
        let mut all: Vec<&'static [u8]> = vec![];
        for f in beside(files, |f| fs::read(f).ok()) {
            all.extend(members(f?.leak())); // this process ends soon
        }
        let objects: Vec<Object> = beside(&all, |b| Object::read(b)).into_iter().flatten().collect();
        let (mut named, mut twice) = (HashMap::new(), HashSet::new());
        let mut first: HashMap<&str, &str> = HashMap::new();
        for (i, o) in objects.iter().enumerate() {
            for (j, s) in o.symbols.iter().enumerate() {
                if s.global && s.section != 0 {
                    named.entry(s.name.clone()).or_insert((i, j));
                }
                for (a, z, krate) in crates(&s.name) {
                    if *first.entry(krate).or_insert(&s.name[a..z]) != &s.name[a..z] {
                        twice.insert(krate.to_string());
                    }
                }
            }
        }
        Some(Program { objects, named, twice, sources: Default::default() })
    }

    /// A name without what says nothing of the function: the number of its crate, and that of the piece it was compiled in.
    fn plain(&self, name: &str) -> String {
        let (mut out, mut at) = (String::new(), 0);
        for (a, z, krate) in crates(name) {
            if a >= at && !self.twice.contains(krate) {
                out += &name[at..a];
                at = z;
            }
        }
        out += &name[at..];
        if let Some(i) = out.rfind(".llvm.")
            && out[i + 6..].bytes().all(|c| c.is_ascii_digit())
        {
            out.truncate(i);
        }
        out
    }

    fn alone(&self, p: Piece) -> String {
        let mut h = Sum::new();
        self.put(p, &mut HashMap::new(), &mut h);
        h.end()
    }

    /// Adds a piece and all data it refers to. `seen`: what was added before, by its place in the row.
    fn put(&self, p: Piece, seen: &mut HashMap<Piece, u64>, h: &mut Sum) {
        if let Some(k) = seen.get(&p) {
            h.num(*k);
            return;
        }
        seen.insert(p, seen.len() as u64 + 1);
        h.num(0);
        let (object, section, from, to) = p;
        let o = &self.objects[object];
        if let Some(whole) = &o.lump {
            h.put(whole.as_bytes());
            return;
        }
        let s = &o.sections[section];
        let body = o.body(section);
        if s.is.zeroed {
            h.num((to - from) as u64);
        } else {
            let part = &body[from.min(body.len())..to.min(body.len())];
            // core::panic::Location: a pointer to the file name, its length, row, column
            let nameless = || o.inside(section).filter(|y| y.is != Is::Section).all(|y| ["anon.", "alloc_", ".rdata", ".data"].iter().any(|n| y.name.contains(n)));
            let numbers = |at: usize| n64(part, at) >> 32 != 0 && n64(part, at) as u32 != 0;
            let location =
                !s.is.code && part.len() == 24 && numbers(16) && matches!(s.relocs[..], [ref r] if r.at == 0 && self.is_a_place((object, section), r, n64(part, 16))) && nameless();
            h.put(if location { &part[..16] } else { part });
        }
        for r in s.relocs[s.relocs.partition_point(|r| r.at < from as u64)..].iter().take_while(|r| r.at < to as u64) {
            h.num(r.at - from as u64);
            h.num(r.kind.number());
            self.put_target(object, s.is.code.then_some((body, r.at as usize)), r.kind, r.symbol, r.plus, seen, h);
        }
    }

    /// Adds what an address points to. `code`: the instructions it stands in, and where.
    #[allow(clippy::too_many_arguments)]
    fn put_target(&self, object: usize, code: Option<(&[u8], usize)>, kind: Kind, symbol: u32, plus: i64, seen: &mut HashMap<Piece, u64>, h: &mut Sum) {
        let Some(y) = self.objects[object].symbols.get(symbol as usize) else { return };
        let found = if y.section != 0 { Some((object, symbol as usize)) } else { self.named.get(&y.name).copied() };
        let Some((object, symbol)) = found else {
            h.put(y.name.as_bytes()); // out of the system's libraries
            h.num(plus as u64);
            return;
        };
        let o = &self.objects[object];
        let y = &o.symbols[symbol];
        let s = &o.sections[y.section];
        let near = matches!(kind, Kind::Near(_));
        // from the start of the symbol to the byte that is meant, when nothing follows the address in its instruction
        let offset = plus + if near { 4 } else { 0 };
        if s.is.code {
            // who is called is seen while it runs; here only that it is him
            let (mut name, mut plus) = (if y.is == Is::Section { &s.name } else { &y.name }, plus);
            let mut start = y.is == Is::Function && offset == 0;
            if y.is == Is::Section {
                let inside = o.inside(y.section).filter(|f| f.is == Is::Function && f.value as i64 <= offset);
                if let Some(f) = inside.max_by_key(|f| f.value) {
                    (name, plus) = (&f.name, plus - f.value as i64);
                    start = f.value as i64 == offset;
                }
            }
            h.put(self.plain(name).as_bytes());
            h.num(plus as u64);
            if !start {
                self.put((object, y.section, 0, s.len), seen, h); // nobody is seen to come in here: so what stands there counts
            }
            return;
        }
        let ways = match code {
            Some((body, at)) if near => following(body, at),
            _ => vec![0],
        };
        // the numbers that a COFF object keeps together without a name
        if let Some((body, at)) = code
            && o.coff
            && o.lump.is_none()
            && s.name == ".rdata"
            && !s.is.single
            && y.is == Is::Section
            && s.relocs.is_empty()
        {
            for k in ways {
                let a = (offset + k).clamp(0, s.len as i64) as usize;
                let wide = if a % 16 == 0 { reads(body, at).max(16) } else { reads(body, at) };
                self.put((object, y.section, a, (a + wide).min(s.len)), seen, h);
            }
            return;
        }
        if !s.is.merge {
            h.num(plus as u64);
            h.num(y.value);
            self.put((object, y.section, 0, s.len), seen, h);
            return;
        }
        if y.is != Is::Section && y.size > 0 {
            h.num(plus as u64);
            self.put((object, y.section, y.value as usize, (y.value + y.size) as usize), seen, h);
            return;
        }
        let (body, entry) = (o.body(y.section), s.entry.max(1) as i64);
        let table = matches!(kind, Kind::Near(9 | 41 | 42)); // through the table of addresses: always the start
        for k in ways {
            let a = y.value as i64 + if table { plus } else { offset } + k;
            if s.is.strings {
                let a = a.clamp(0, body.len() as i64) as usize;
                let end = body[a..].chunks(entry as usize).position(|c| c.iter().all(|x| *x == 0));
                self.put((object, y.section, a, end.map_or(body.len(), |z| a + (z + 1) * entry as usize)), seen, h);
                continue;
            }
            h.num(a.rem_euclid(entry) as u64);
            let first = a.div_euclid(entry) * entry;
            // not on the first byte of an entry: it may be counted from before the entry, so its neighbour goes along
            for e in if a == first { vec![first] } else { vec![first, first + entry] } {
                if e >= 0 && e + entry <= body.len() as i64 {
                    self.put((object, y.section, e as usize, (e + entry) as usize), seen, h);
                }
            }
        }
    }

    /// The section a symbol stands for, wherever it lies.
    fn section_of(&self, object: usize, symbol: u32) -> Option<(usize, usize)> {
        let y = self.objects[object].symbols.get(symbol as usize)?;
        let (o, s) = if y.section != 0 { (object, symbol as usize) } else { *self.named.get(&y.name)? };
        Some((o, self.objects[o].symbols[s].section))
    }

    /// The tests that a `main` made by rustc hands over, if this is one: descriptions with names, a source file and a function, by themselves or in a row of addresses.
    fn tests_of(&self, object: usize, section: usize) -> Vec<(usize, usize)> {
        let data = |(o, s): (usize, usize)| -> Vec<(usize, usize)> {
            self.objects[o].sections[s].relocs.iter().filter_map(|r| self.section_of(o, r.symbol)).filter(|(o, s)| !self.objects[*o].sections[*s].is.code).collect()
        };
        let test = |&(o, s): &(usize, usize)| {
            let r = &self.objects[o].sections[s].relocs;
            let calls = r.iter().any(|r| self.section_of(o, r.symbol).is_some_and(|(o, s)| self.objects[o].sections[s].is.code));
            calls && r.iter().any(|r| self.source_file((o, s), r).is_some())
        };
        let near = data((object, section));
        let rows = near.iter().filter(|(o, s)| self.objects[*o].sections[*s].relocs.len() * 8 == self.objects[*o].sections[*s].len);
        let far: Vec<_> = rows.flat_map(|r| data(*r)).collect();
        near.into_iter().chain(far).filter(test).collect()
    }

    /// All texts in a description of a test (its name is one of them), and its fingerprint: all but the rows and columns where it stands in the source.
    fn test(&self, (object, section): (usize, usize)) -> (Vec<String>, String) {
        let o = &self.objects[object];
        let (s, body) = (&o.sections[section], o.body(section));
        let (mut texts, mut h, mut seen) = (vec![], Sum::new(), HashMap::new());
        let address = |at: usize| s.relocs.iter().find(|r| r.at == at as u64);
        for at in (0..body.len()).step_by(8) {
            if let Some(r) = address(at) {
                self.put_target(object, None, r.kind, r.symbol, r.plus, &mut seen, &mut h);
                texts.extend(self.text((object, section), r).map(|b| String::from_utf8_lossy(b).into_owned()));
                continue;
            }
            // a length stands behind an address, a choice is small, and what is unused is large
            let n = n64(body, at);
            let place = (4..1 << 32).contains(&n) && (at == 0 || address(at - 8).is_none());
            h.num(if place { 4 } else { n });
        }
        (texts, h.end())
    }

    /// Is there something at that row and column of a source file here? A panic tells such a place; most data that only looks like it does not.
    /// (The compiler, and so the linker, runs in the folder that the names of the files start from.)
    fn is_a_place(&self, from: (usize, usize), r: &Reloc, numbers: u64) -> bool {
        let (row, column) = (numbers as u32 as usize, (numbers >> 32) as usize);
        let Some(name) = self.source_file(from, r) else { return false };
        if name.contains("/registry/src/") {
            return false; // nobody changes those: let the numbers count
        }
        let mut sources = self.sources.lock().unwrap();
        let rows = sources.entry(name.clone()).or_insert_with(|| fs::read_to_string(&name).unwrap_or_default().lines().map(String::from).collect());
        rows.get(row - 1).and_then(|l| l.chars().nth(column - 1)).is_some_and(|c| !c.is_whitespace())
    }

    fn source_file(&self, from: (usize, usize), r: &Reloc) -> Option<String> {
        let b = self.text(from, r)?;
        let b = b.strip_suffix(b"\0").unwrap_or(b);
        b.ends_with(b".rs").then(|| String::from_utf8_lossy(b).into_owned())
    }

    /// The text that an address in the data points to, in whatever object it lies. Its length stands behind the address:
    /// where it ends is not to be seen, for a text of 16 letters may lie in a row with all else that is 16 bytes long.
    fn text(&self, (object, section): (usize, usize), r: &Reloc) -> Option<&[u8]> {
        let len = self.objects[object].body(section).get(r.at as usize + 8..)?.first_chunk().map(|b| u64::from_le_bytes(*b))?;
        let y = self.objects[object].symbols.get(r.symbol as usize)?;
        let (object, symbol) = if y.section != 0 { (object, r.symbol as usize) } else { *self.named.get(&y.name)? };
        let o = &self.objects[object];
        let y = &o.symbols[symbol];
        let at = usize::try_from(y.value as i64 + r.plus).ok()?;
        o.body(y.section).get(at..at.checked_add(len as usize)?).filter(|_| !o.sections[y.section].is.code)
    }
}

/// Writes `<program>.parts`: a word on the program (`harness` or `plain`), what always counts, all of it in 1 fingerprint, then `address fingerprint name` for each function.
///
/// `files`: the objects and archives the linker was given. `functions`: where each function lies in the program. `more`: a word on everything else that went in.
/// Which of two functions with one name came into the program does not show, so they count together. Nor does it show which objects of an archive came in, so what
/// runs before `main` and what each thread starts with is taken from all of them.
pub fn write(files: &[PathBuf], functions: &[(u64, String)], more: &str, kind: &str, to: &Path) -> Option<()> {
    let program = Program::read(files)?;
    // A `main` that rustc made does nothing but hand over the tests. Each of them counts by its own description, so one new test does not make all others run.
    let (mut tests, mut frames) = (BTreeSet::new(), HashSet::new());
    if kind == "harness" {
        for i in 0..program.objects.len() {
            let mains: BTreeSet<usize> = program.objects[i].symbols.iter().filter(|y| y.is == Is::Function && y.section != 0 && is_main(&y.name)).map(|y| y.section).collect();
            for s in mains {
                let all = program.tests_of(i, s);
                if !all.is_empty() {
                    frames.insert((i, s));
                }
                for (texts, sum) in all.into_iter().map(|t| program.test(t)) {
                    tests.extend(texts.into_iter().filter(|t| !t.contains('\n')).map(|t| (t, sum.clone())));
                }
            }
        }
    }
    let wanted: HashSet<&str> = functions.iter().map(|f| &*f.1).collect();
    let of_one = |i: &usize| {
        let (i, o) = (*i, &program.objects[*i]);
        let (mut always, mut sums) = (vec![], vec![]);
        for (k, s) in o.sections.iter().enumerate() {
            let early = [".init_array", ".fini_array", ".ctors", ".CRT$"].iter().any(|n| s.name.starts_with(n));
            if s.is.loaded && (s.is.thread_local || early || gathered(&s.name)) {
                always.push(program.alone((i, k, 0, s.len)));
            }
        }
        for y in o.symbols.iter().filter(|y| y.is == Is::Function && y.section != 0) {
            let Some(name) = wanted.get(&*y.name) else { continue };
            let s = &o.sections[y.section];
            let (mut h, mut seen) = (Sum::new(), HashMap::new());
            if !frames.contains(&(i, y.section)) {
                program.put((i, y.section, 0, s.len), &mut seen, &mut h);
                for with in &s.with {
                    program.put((i, *with, 0, o.sections[*with].len), &mut seen, &mut h);
                }
            }
            sums.push((*name, program.plain(name), h.end()));
        }
        (always, sums)
    };
    let mut always = BTreeSet::from([Sum::of(more.as_bytes())]);
    let mut sums: HashMap<String, BTreeSet<String>> = HashMap::new();
    let mut known: HashMap<&str, String> = HashMap::new();
    for (early, functions) in beside(&(0..program.objects.len()).collect::<Vec<_>>(), of_one) {
        always.extend(early);
        for (name, plain, sum) in functions {
            sums.entry(plain.clone()).or_default().insert(sum);
            known.insert(name, plain);
        }
    }
    // a linker may lay two functions that are the same in one place: then all their names stand there
    let mut at: BTreeMap<u64, BTreeSet<&str>> = BTreeMap::new();
    for (a, name) in functions {
        if let Some(plain) = known.get(&**name) {
            at.entry(*a).or_default().insert(plain);
        }
    }
    let always = Sum::of(always.into_iter().collect::<String>().as_bytes());
    let mut out = String::new();
    let mut whole = Sum::new(); // where the functions lie does not count
    whole.put(always.as_bytes());
    for (a, names) in at {
        let all: String = names.iter().flat_map(|n| sums[*n].iter().map(|s| &**s)).collect();
        let row = format!("{} {}\n", Sum::of(all.as_bytes()), names.into_iter().collect::<Vec<_>>().join(" + "));
        whole.put(row.as_bytes());
        out += &format!("{a:x} {row}");
    }
    for (name, sum) in tests {
        let row = format!("test {sum} {name}\n");
        whole.put(row.as_bytes());
        out += &row;
    }
    fs::write(to, format!("{kind}\n{always}\n{}\n{out}", whole.end())).ok()
}

/// The same for a program that only counts as a whole: `<kind> brief`, and no more functions than needed to see that it asks for the whole environment.
pub fn write_brief(functions: &[(u64, String)], whole: &str, kind: &str, to: &Path) -> Option<()> {
    let rows: String = functions.iter().filter(|f| f.1.contains(ALL_WORDS)).map(|f| format!("{:x} - {}\n", f.0, f.1)).collect();
    fs::write(to, format!("{kind} brief\n-\n{whole}\n{rows}")).ok()
}

/// A section with a name of its own, that a program walks through from its start to its end: nobody refers to what lies in it.
fn gathered(name: &str) -> bool {
    let usual = [
        "text",
        "rodata",
        "rdata",
        "data",
        "bss",
        "tdata",
        "tbss",
        "tls",
        "eh_frame",
        "gcc_except_table",
        "xdata",
        "pdata",
        "debug",
        "note",
        "comment",
        "init",
        "fini",
        "idata",
        "edata",
        "drectve",
        "llvm",
        "rsrc",
        "ldata",
        "lrodata",
        "lbss",
        "sdata",
        "gnu",
        "stapsdt",
        "probes",
    ];
    !name.is_empty() && !name.strip_prefix('.').is_some_and(|n| usual.iter().any(|u| n.starts_with(u)))
}

/// `main` right in the crate, in both ways that names are written.
fn is_main(name: &str) -> bool {
    match name.strip_prefix("_ZN") {
        Some(rest) => {
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            rest[..digits].parse::<usize>().ok().and_then(|n| rest.get(digits + n..)).is_some_and(|r| r.starts_with("4main17h"))
        }
        None => name.starts_with("_RNvCs") && name.ends_with("4main") && crates(name).len() == 1,
    }
}

/// In the name of the function that asks for all of the environment at once.
pub const ALL_WORDS: &str = "3std3env7vars_os";

/// The same read back.
#[derive(Default)]
pub struct Parts {
    pub harness: bool,
    pub always: String,
    pub whole: String,
    /// The whole program counts, whatever was seen of it: its tests ran together.
    pub together: bool,
    #[cfg(target_os = "linux")]
    pub stops: Mutex<crate::linux::Stops>,
    /// Where the functions begin, sorted, and the short name of each.
    pub at: Vec<u64>,
    pub names: Vec<String>,
    pub long: HashMap<String, String>,
    pub sums: HashMap<String, String>,
    /// How each test is described (must it panic, and such), by its name.
    pub tests: HashMap<String, String>,
}
impl Parts {
    pub fn read(path: &Path) -> Option<Parts> {
        let all = fs::read_to_string(path).ok()?;
        let mut lines = all.lines();
        let kind = lines.next()?;
        let mut p = Parts { harness: kind.starts_with("harness"), always: lines.next()?.into(), whole: lines.next()?.into(), ..Default::default() };
        if kind.ends_with(" brief") {
            return Some(p);
        }
        for l in lines {
            let mut w = l.splitn(3, ' ');
            let (at, sum, name) = (w.next()?, w.next()?, w.next()?);
            if at == "test" {
                *p.tests.entry(name.into()).or_default() += sum;
                continue;
            }
            let at = u64::from_str_radix(at, 16).ok()?;
            let short = Sum::of(name.as_bytes())[..16].to_string();
            p.at.push(at);
            p.names.push(short.clone());
            p.sums.insert(short.clone(), sum.into());
            p.long.insert(short, name.into());
        }
        Some(p)
    }
    /// Only what is needed to run all tests of a program together: stops where it begins, and where it asks for the whole environment.
    pub fn read_together(path: &Path, exe: &Path) -> Option<Parts> {
        let all = fs::read_to_string(path).ok()?;
        let mut lines = all.lines();
        let mut p = Parts { harness: lines.next()?.starts_with("harness"), always: lines.next()?.into(), whole: lines.next()?.into(), together: true, ..Default::default() };
        let mut stops = BTreeMap::from([(crate::image::entry(exe)?, "the start")]);
        for l in lines.filter(|l| l.contains(ALL_WORDS)) {
            let mut w = l.splitn(3, ' ');
            stops.insert(u64::from_str_radix(w.next()?, 16).ok()?, w.nth(1)?);
        }
        for (at, name) in stops {
            p.at.push(at);
            p.names.push(name.into());
            p.long.insert(name.into(), name.into());
        }
        Some(p)
    }
}
