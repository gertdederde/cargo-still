//! What a test program is made of: each function, with a fingerprint that changes only when what the function does can have changed. It covers the bytes of the function and all data it
//! refers to, however deep: numbers, tables, texts. A call counts by the name of who is called; whether that one changed is his own fingerprint.
//!
//! One thing is left out on purpose: the row and column in a panic's `Location` (its file stays). A remark higher up in a file is no change of the program.
use crate::object::{Is, Kind, Object, members};
use crate::sum::Sum;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::{fs, path::Path, path::PathBuf};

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

/// A stretch of a section: object, section, from, to.
type Piece = (usize, usize, usize, usize);

struct Program {
    objects: Vec<Object>,
    /// Who carries a name that all objects can see: object, symbol.
    named: HashMap<String, (usize, usize)>,
    /// Names that more than one crate has (two versions of one library): there the number stays, or they would be taken for each other.
    twice: HashSet<String>,
}

impl Program {
    fn read(files: &[PathBuf]) -> Option<Program> {
        let mut objects = vec![];
        for f in files {
            objects.extend(members(&fs::read(f).ok()?).into_iter().filter_map(Object::read));
        }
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
        Some(Program { objects, named, twice })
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
            let location = !s.is.code && part.len() == 24 && matches!(s.relocs[..], [r] if r.at == 0 && self.names_a_source_file(o, r.symbol, r.plus));
            h.put(if location { &part[..16] } else { part });
        }
        for r in s.relocs.iter().filter(|r| (from as u64..to as u64).contains(&r.at)) {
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
            if y.is == Is::Section {
                let inside = o.symbols.iter().filter(|f| f.section == y.section && f.is == Is::Function && f.value as i64 <= offset);
                if let Some(f) = inside.max_by_key(|f| f.value) {
                    (name, plus) = (&f.name, plus - f.value as i64);
                }
            }
            h.put(self.plain(name).as_bytes());
            h.num(plus as u64);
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

    fn names_a_source_file(&self, o: &Object, symbol: u32, plus: i64) -> bool {
        let Some(y) = o.symbols.get(symbol as usize).filter(|y| y.section != 0) else { return false };
        let b = o.body(y.section);
        let b = &b[((y.value as i64 + plus).clamp(0, b.len() as i64)) as usize..];
        let b = if y.size > 0 { &b[..(y.size as usize).min(b.len())] } else { b };
        b[..b.iter().position(|c| *c == 0).unwrap_or(b.len())].ends_with(b".rs")
    }
}

/// Writes `<program>.parts`: a word on the program (`harness` or `plain`), what always counts, then `address fingerprint name` for each function.
///
/// `files`: the objects and archives the linker was given. `functions`: where each function lies in the program. `more`: a word on everything else that went in.
/// Which of two functions with one name came into the program does not show, so they count together. Nor does it show which objects of an archive came in, so what
/// runs before `main` and what each thread starts with is taken from all of them.
pub fn write(files: &[PathBuf], functions: &[(u64, String)], more: &str, kind: &str, to: &Path) -> Option<()> {
    let program = Program::read(files)?;
    let wanted: HashSet<&str> = functions.iter().map(|f| &*f.1).collect();
    let mut always = BTreeSet::from([Sum::of(more.as_bytes())]);
    let mut sums: HashMap<String, BTreeSet<String>> = HashMap::new();
    let mut known: HashMap<&str, String> = HashMap::new();
    for (i, o) in program.objects.iter().enumerate() {
        for (k, s) in o.sections.iter().enumerate() {
            let early = [".init_array", ".fini_array", ".ctors", ".CRT$"].iter().any(|n| s.name.starts_with(n));
            if s.is.loaded && (s.is.thread_local || early) {
                always.insert(program.alone((i, k, 0, s.len)));
            }
        }
        for y in o.symbols.iter().filter(|y| y.is == Is::Function && y.section != 0) {
            let Some(name) = wanted.get(&*y.name) else { continue };
            let s = &o.sections[y.section];
            let (mut h, mut seen) = (Sum::new(), HashMap::new());
            program.put((i, y.section, 0, s.len), &mut seen, &mut h);
            for with in &s.with {
                program.put((i, *with, 0, o.sections[*with].len), &mut seen, &mut h);
            }
            let plain = known.entry(name).or_insert_with(|| program.plain(name));
            sums.entry(plain.clone()).or_default().insert(h.end());
        }
    }
    // a linker may lay two functions that are the same in one place: then all their names stand there
    let mut at: BTreeMap<u64, BTreeSet<&str>> = BTreeMap::new();
    for (a, name) in functions {
        if let Some(plain) = known.get(&**name) {
            at.entry(*a).or_default().insert(plain);
        }
    }
    let mut out = format!("{kind}\n{}\n", Sum::of(always.into_iter().collect::<String>().as_bytes()));
    for (a, names) in at {
        let all: String = names.iter().flat_map(|n| sums[*n].iter().map(|s| &**s)).collect();
        out += &format!("{a:x} {} {}\n", Sum::of(all.as_bytes()), names.into_iter().collect::<Vec<_>>().join(" + "));
    }
    fs::write(to, out).ok()
}

/// The same read back.
#[derive(Default)]
pub struct Parts {
    pub harness: bool,
    pub always: String,
    /// Where the functions begin, sorted, and the short name of each.
    pub at: Vec<u64>,
    pub names: Vec<String>,
    pub long: HashMap<String, String>,
    pub sums: HashMap<String, String>,
}
impl Parts {
    pub fn read(path: &Path) -> Option<Parts> {
        let all = fs::read_to_string(path).ok()?;
        let mut lines = all.lines();
        let mut p = Parts { harness: lines.next()? == "harness", always: lines.next()?.into(), ..Default::default() };
        for l in lines {
            let mut w = l.splitn(3, ' ');
            let (at, sum, name) = (u64::from_str_radix(w.next()?, 16).ok()?, w.next()?, w.next()?);
            let short = Sum::of(name.as_bytes())[..16].to_string();
            p.at.push(at);
            p.names.push(short.clone());
            p.sums.insert(short.clone(), sum.into());
            p.long.insert(short, name.into());
        }
        Some(p)
    }
}
