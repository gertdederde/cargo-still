//! Reads the object files a program is linked from: ELF (Linux) and COFF (Windows), 64 bit x86 only. In an object an address still stands as a name, so a function
//! that only moved looks the same as before.
use crate::image::{n16, n32, n64, short, text};
use crate::sum::Sum;
use std::{borrow::Cow, collections::HashMap};

/// What a section holds.
#[derive(Clone, Copy, Default, PartialEq)]
pub struct Traits {
    pub loaded: bool,
    pub code: bool,
    pub thread_local: bool,
    /// Many small things that the linker may lay on top of each other (ELF).
    pub merge: bool,
    pub strings: bool,
    /// Only a length, no bytes.
    pub zeroed: bool,
    /// Holds one thing only (COMDAT, COFF).
    pub single: bool,
}
/// An address that stands in a section: where, to which symbol, and how far past it.
#[derive(Clone, Copy)]
pub struct Reloc {
    pub at: u64,
    pub kind: Kind,
    pub symbol: u32,
    pub plus: i64,
}
#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    /// Counted from the end of the address itself; what follows it in the instruction is not told.
    Near(u32),
    Other(u32),
}
impl Kind {
    pub fn number(self) -> u64 {
        match self {
            Kind::Near(n) | Kind::Other(n) => n as u64,
        }
    }
}
#[derive(Default)]
pub struct Section {
    pub name: String,
    pub is: Traits,
    pub at: usize,
    pub len: usize,
    /// How long one entry is, in a merged section.
    pub entry: usize,
    pub relocs: Vec<Reloc>,
    /// Sections that belong to this one: where to go when something in the function panics.
    pub with: Vec<usize>,
}
#[derive(Clone, Copy, PartialEq)]
pub enum Is {
    Function,
    Section,
    Other,
}
pub struct Symbol {
    pub name: String,
    pub is: Is,
    pub global: bool,
    /// 0: it lies in another object.
    pub section: usize,
    pub value: u64,
    pub size: u64,
}
pub struct Object {
    bytes: Cow<'static, [u8]>,
    pub sections: Vec<Section>,
    pub symbols: Vec<Symbol>,
    /// The symbols that lie in each section.
    pub lie_in: Vec<Vec<u32>>,
    pub coff: bool,
    /// The fingerprint of the whole, for an object whose functions share one section and cannot be told apart safely.
    pub lump: Option<String>,
}

impl Object {
    pub fn read(b: &'static [u8]) -> Option<Object> {
        let mut o = if b.starts_with(b"\x7fELF\x02") { elf(b) } else { coff(b) }?;
        o.lie_in = vec![vec![]; o.sections.len()];
        for (i, y) in o.symbols.iter().enumerate().filter(|y| y.1.section != 0) {
            o.lie_in.get_mut(y.section)?.push(i as u32);
        }
        Some(o)
    }
    /// The symbols that lie in a section.
    pub fn inside(&self, section: usize) -> impl Iterator<Item = &Symbol> {
        self.lie_in[section].iter().map(|i| &self.symbols[*i as usize])
    }
    pub fn body(&self, section: usize) -> &[u8] {
        let s = &self.sections[section];
        if s.is.zeroed { &[] } else { self.bytes.get(s.at..s.at + s.len).unwrap_or_default() }
    }
}

/// The objects in an archive (`.rlib`, `.a`), or the one object itself.
pub fn members(b: &'static [u8]) -> Vec<&'static [u8]> {
    if !b.starts_with(b"!<arch>\n") {
        return vec![b];
    }
    let (mut out, mut a) = (vec![], 8);
    while let Some(head) = b.get(a..a + 60) {
        let Ok(len) = String::from_utf8_lossy(&head[48..58]).trim().parse::<usize>() else { break };
        out.extend(b.get(a + 60..a + 60 + len));
        a += 60 + len + len % 2;
    }
    out
}

fn elf(b: &'static [u8]) -> Option<Object> {
    const X86_64: usize = 62;
    if n16(b, 18) != X86_64 {
        return None;
    }
    let (at, mut count, mut names) = (n64(b, 40) as usize, n16(b, 60), n16(b, 62));
    let head = |i: usize| at + i * 64;
    if count == 0 && at != 0 {
        count = n64(b, head(0) + 32) as usize; // more than fit in 16 bits
    }
    if names == 0xffff {
        names = n32(b, head(0) + 40) as usize;
    }
    let strings = n64(b, head(names) + 24) as usize;
    let mut sections: Vec<Section> = (0..count)
        .map(head)
        .map(|h| {
            let flags = n64(b, h + 8);
            let is = Traits {
                loaded: flags & 2 != 0,
                code: flags & 4 != 0,
                thread_local: flags & 0x400 != 0,
                merge: flags & 0x10 != 0,
                strings: flags & 0x20 != 0,
                zeroed: n32(b, h + 4) == 8,
                single: false,
            };
            Section {
                name: text(b, strings + n32(b, h) as usize),
                is,
                at: n64(b, h + 24) as usize,
                len: n64(b, h + 32) as usize,
                entry: n64(b, h + 56) as usize,
                relocs: vec![],
                with: vec![],
            }
        })
        .collect();
    let mut symbols = vec![];
    let more = (0..count).map(head).find(|&h| n32(b, h + 4) == 18).map(|h| n64(b, h + 24) as usize);
    for h in (0..count).map(head).filter(|&h| n32(b, h + 4) == 2) {
        let names = n64(b, head(n32(b, h + 40) as usize) + 24) as usize;
        let (at, len) = (n64(b, h + 24) as usize, n64(b, h + 32) as usize);
        for (k, s) in (at..at + len).step_by(24).enumerate() {
            let (info, section) = (*b.get(s + 4)?, n16(b, s + 6));
            let section = if section == 0xffff {
                n32(b, more? + k * 4) as usize
            } else if section >= 0xff00 {
                0
            } else {
                section
            };
            let is = match info & 15 {
                2 | 10 => Is::Function,
                3 => Is::Section,
                _ => Is::Other,
            };
            symbols.push(Symbol { name: text(b, names + n32(b, s) as usize), is, global: info >> 4 != 0, section, value: n64(b, s + 8), size: n64(b, s + 16) });
        }
    }
    for h in (0..count).map(head) {
        let to = n32(b, h + 44) as usize;
        match n32(b, h + 4) {
            9 if sections.get(to).is_some_and(|s| s.is.loaded) => return None, // REL: not used on x86-64
            4 if sections.get(to).is_some_and(|s| s.is.loaded) => {}
            _ => continue,
        }
        let (at, len) = (n64(b, h + 24) as usize, n64(b, h + 32) as usize);
        let kind = |k: u32| if matches!(k, 2 | 4 | 9 | 19 | 22 | 26 | 41..=44) { Kind::Near(k) } else { Kind::Other(k) };
        let mut relocs: Vec<Reloc> =
            (at..at + len).step_by(24).map(|r| Reloc { at: n64(b, r), kind: kind(n32(b, r + 8)), symbol: n32(b, r + 12), plus: n64(b, r + 16) as i64 }).collect();
        relocs.sort_by_key(|r| r.at);
        sections[to].relocs = relocs;
    }
    let tables: HashMap<String, usize> = sections.iter().enumerate().filter_map(|(i, s)| Some((s.name.strip_prefix(".gcc_except_table")?.to_string(), i))).collect();
    for s in sections.iter_mut().filter(|s| s.is.code) {
        s.with = s.name.strip_prefix(".text").and_then(|n| tables.get(n)).into_iter().chain(tables.get("")).copied().collect();
    }
    Some(Object { bytes: b.into(), sections, symbols, lie_in: vec![], coff: false, lump: None })
}

/// In COFF the number that goes with an address stands in the bytes themselves: it is taken out here, and zeros are left behind.
fn coff(b: &'static [u8]) -> Option<Object> {
    const X86_64: usize = 0x8664;
    let big = n16(b, 0) == 0 && n16(b, 2) == 0xffff;
    if b.len() < 56 || n16(b, if big { 6 } else { 0 }) != X86_64 || big && n16(b, 4) < 2 {
        return None;
    }
    let (count, at, many, first, long) =
        if big { (n32(b, 44) as usize, n32(b, 48) as usize, n32(b, 52) as usize, 56, 20) } else { (n16(b, 2), n32(b, 8) as usize, n32(b, 12) as usize, 20 + n16(b, 16), 18) };
    let names = at + many * long;
    let mut bytes = b.to_vec();
    let mut sections = vec![Section::default()];
    for h in (0..count).map(|i| first + i * 40) {
        let mut name = short(b, h);
        if let Some(n) = name.strip_prefix('/').and_then(|n| n.parse::<usize>().ok()) {
            name = text(b, names + n);
        }
        let flags = n32(b, h + 36);
        let is = Traits {
            loaded: flags & 0xa00 == 0,
            code: flags & 0x2000_0020 != 0,
            thread_local: name.starts_with(".tls"),
            zeroed: flags & 0x80 != 0,
            single: flags & 0x1000 != 0,
            ..Default::default()
        };
        let (len, from, mut table, mut relocs_n) = (n32(b, h + 16) as usize, n32(b, h + 20) as usize, n32(b, h + 24) as usize, n16(b, h + 32));
        if flags & 0x0100_0000 != 0 && relocs_n == 0xffff {
            relocs_n = (n32(b, table) as usize).checked_sub(1)?;
            table += 10;
        }
        let mut relocs = vec![];
        for r in (0..relocs_n).map(|k| table + k * 10).filter(|_| is.loaded) {
            let (offset, symbol, kind) = (n32(b, r) as usize, n32(b, r + 4), n16(b, r + 8) as u32);
            let wide = match kind {
                0 => continue,
                1 => 8,
                10 => 2,
                _ => 4,
            };
            let field = from + offset..from + offset + wide;
            let was = b.get(field.clone())?;
            let plus = match wide {
                8 => n64(was, 0) as i64,
                4 => n32(was, 0) as i32 as i64,
                _ => n16(was, 0) as i64,
            };
            bytes[field].fill(0);
            // kinds 5 to 9 say themselves how much of the instruction follows
            relocs.push(Reloc { at: offset as u64, symbol, kind: if kind == 4 { Kind::Near(4) } else { Kind::Other(kind) }, plus: if kind == 4 { plus - 4 } else { plus } });
        }
        relocs.sort_by_key(|r| r.at);
        sections.push(Section { name, is, at: from, len, entry: 0, relocs, with: vec![] });
    }
    let (mut symbols, mut k): (Vec<Symbol>, usize) = (vec![], 0);
    let mut belongs: Vec<(usize, usize)> = vec![];
    while k < many {
        let s = at + k * long;
        let name = if n32(b, s) == 0 { text(b, names + n32(b, s + 4) as usize) } else { short(b, s) };
        let section = if big { n32(b, s + 12) as i32 } else { n16(b, s + 12) as u16 as i16 as i32 }.max(0) as usize;
        let end = s + long;
        let (class, extra) = (*b.get(end - 2)?, *b.get(end - 1)? as usize);
        let itself = class == 3 && extra > 0 && section > 0 && n32(b, s + 8) == 0 && sections.get(section)?.name == name;
        if itself && b.get(end + 14) == Some(&5) {
            belongs.push((n16(b, end + 12) | if big { n16(b, end + 16) << 16 } else { 0 }, section));
        }
        let is = if itself {
            Is::Section
        } else if n16(b, end - 4) >> 4 == 2 {
            Is::Function
        } else {
            Is::Other
        };
        symbols.push(Symbol { name, is, global: class == 2, section, value: n32(b, s + 8) as u64, size: 0 });
        symbols.extend((0..extra).map(|_| Symbol { name: String::new(), is: Is::Other, global: false, section: 0, value: 0, size: 0 }));
        k += 1 + extra;
    }
    let tables: Vec<(String, usize)> = sections.iter().enumerate().filter_map(|(i, s)| Some((s.name.strip_prefix(".xdata$")?.to_string(), i))).collect();
    let by_name: HashMap<&str, usize> = tables.iter().map(|(n, i)| (&**n, *i)).collect();
    for s in sections.iter_mut().filter(|s| s.is.code) {
        s.with.extend(s.name.strip_prefix(".text$").and_then(|n| by_name.get(n)));
    }
    for (of, s) in belongs {
        if sections[s].name.starts_with(".xdata") && of < sections.len() && !sections[of].with.contains(&s) {
            sections[of].with.push(s);
        }
    }
    let mut o = Object { bytes: bytes.into(), sections, symbols, lie_in: vec![], coff: true, lump: None };
    let mut starts: Vec<Vec<u64>> = vec![vec![]; count + 1];
    for y in o.symbols.iter().filter(|y| y.is == Is::Function && y.section > 0) {
        if !starts[y.section].contains(&y.value) {
            starts[y.section].push(y.value);
        }
    }
    if starts.iter().any(|s| s.len() > 1) || o.sections.iter().any(|s| s.is.code && !s.is.single && s.len > 0) {
        let mut h = Sum::new();
        for (i, s) in o.sections.iter().enumerate().filter(|s| s.1.is.loaded) {
            h.put(s.name.as_bytes());
            h.put(o.body(i));
            for r in &s.relocs {
                let y = o.symbols.get(r.symbol as usize)?;
                h.num(r.at);
                h.num(r.plus as u64);
                h.put(y.name.as_bytes());
                h.num(y.value);
            }
        }
        o.lump = Some(h.end());
    }
    Some(o)
}
