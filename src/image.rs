//! Where each function lies in a linked program, read from the program's own symbol table (ELF, PE) or from the map of Microsoft's linker.
//! Nothing here depends on which linker made the program.
use std::path::Path;

pub fn n16(b: &[u8], a: usize) -> usize {
    b.get(a..a + 2).map_or(0, |b| u16::from_le_bytes(b.try_into().unwrap()) as usize)
}
pub fn n32(b: &[u8], a: usize) -> u32 {
    b.get(a..a + 4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()))
}
pub fn n64(b: &[u8], a: usize) -> u64 {
    b.get(a..a + 8).map_or(0, |b| u64::from_le_bytes(b.try_into().unwrap()))
}
/// The text at `a`, up to its closing zero.
pub fn text(b: &[u8], a: usize) -> String {
    let b = b.get(a..).unwrap_or_default();
    String::from_utf8_lossy(&b[..b.iter().position(|c| *c == 0).unwrap_or(0)]).into_owned()
}
/// A name of at most 8 bytes, as COFF keeps them.
pub fn short(b: &[u8], a: usize) -> String {
    let b = b.get(a..a + 8).unwrap_or_default();
    String::from_utf8_lossy(&b[..b.iter().position(|c| *c == 0).unwrap_or(b.len())]).into_owned()
}

/// (address relative to where the program is loaded, symbol name) of every function.
pub type Functions = Vec<(u64, String)>;

pub fn functions(exe: &[u8]) -> Option<Functions> {
    let all = if exe.starts_with(b"\x7fELF\x02") {
        elf(exe)
    } else if exe.starts_with(b"MZ") {
        pe(exe)
    } else {
        return None;
    };
    (!all.is_empty()).then_some(all)
}

fn elf(b: &[u8]) -> Functions {
    let (sections, count) = (n64(b, 40) as usize, n16(b, 60));
    let head = |i: usize| sections + i * 64;
    let mut out = vec![];
    for i in (0..count).filter(|&i| n32(b, head(i) + 4) == 2) {
        let names = n64(b, head(n32(b, head(i) + 40) as usize) + 24) as usize;
        let (at, len) = (n64(b, head(i) + 24) as usize, n64(b, head(i) + 32) as usize);
        for s in (at..at + len).step_by(24) {
            if matches!(b.get(s + 4).map(|k| k & 15), Some(2 | 10)) && n16(b, s + 6) != 0 {
                out.push((n64(b, s + 8), text(b, names + n32(b, s) as usize)));
            }
        }
    }
    out
}

fn pe(b: &[u8]) -> Functions {
    let pe = n32(b, 60) as usize;
    let (at, count) = (n32(b, pe + 12) as usize, n32(b, pe + 16) as usize);
    if at == 0 {
        return vec![];
    }
    let (sections, names) = (pe + 24 + n16(b, pe + 20), at + count * 18);
    let (mut out, mut k) = (vec![], 0);
    while k < count {
        let s = at + k * 18;
        let section = n16(b, s + 12);
        if n16(b, s + 14) >> 4 == 2 && section > 0 && section < 0x8000 {
            let name = if n32(b, s) == 0 { text(b, names + n32(b, s + 4) as usize) } else { short(b, s) };
            out.push((n32(b, sections + (section - 1) * 40 + 12) as u64 + n32(b, s + 8) as u64, name));
        }
        k += 1 + b.get(s + 17).copied().unwrap_or(0) as usize;
    }
    out
}

/// The same from the text that `link.exe /MAP` writes: a program of that toolchain holds no names itself.
pub fn functions_of_map(map: &str) -> Option<Functions> {
    let base = map.lines().find_map(|l| l.trim().strip_prefix("Preferred load address is "))?;
    let base = u64::from_str_radix(base.trim(), 16).ok()?;
    let row = |l: &str| {
        let w: Vec<&str> = l.split_whitespace().collect();
        let is_function = w.len() >= 5 && w[0].len() == 13 && w[0].as_bytes()[4] == b':' && w[3] == "f";
        is_function.then(|| Some((u64::from_str_radix(w[2], 16).ok()?.checked_sub(base)?, w[1].to_string()))).flatten()
    };
    let all: Functions = map.lines().filter_map(row).collect();
    (!all.is_empty()).then_some(all)
}

/// A fingerprint of a program or library as it will run. Left out: what never reaches the processor (debug information) and what a linker writes anew each time (the hour, a build number).
pub fn as_it_runs(path: &Path) -> Option<String> {
    let mut b = std::fs::read(path).ok()?;
    let mut s = crate::sum::Sum::new();
    if b.starts_with(b"\x7fELF\x02") {
        let (sections, count, names) = (n64(&b, 40) as usize, n16(&b, 60), n16(&b, 62));
        let head = |i: usize| sections + i * 64;
        let strings = n64(&b, head(names) + 24) as usize;
        for h in (0..count).map(head).filter(|&h| n64(&b, h + 8) & 2 != 0) {
            let name = text(&b, strings + n32(&b, h) as usize);
            if name == ".note.gnu.build-id" {
                continue;
            }
            let (kind, at, len) = (n32(&b, h + 4), n64(&b, h + 24) as usize, n64(&b, h + 32) as usize);
            s.put(name.as_bytes());
            s.num(n64(&b, h + 16));
            if kind == 8 { s.num(len as u64) } else { s.put(b.get(at..at + len)?) }
        }
        return Some(s.end());
    }
    if b.starts_with(b"MZ") {
        for (at, len) in changing_parts_of_pe(&b).unwrap_or_default() {
            if let Some(b) = b.get_mut(at..at + len) {
                b.fill(0);
            }
        }
    }
    s.put(&b);
    Some(s.end())
}

fn changing_parts_of_pe(b: &[u8]) -> Option<Vec<(usize, usize)>> {
    let pe = n32(b, 60) as usize;
    let (head, sections) = (pe + 24, pe + 24 + n16(b, pe + 20));
    if n16(b, head) != 0x20b {
        return None;
    }
    let mut out = vec![(pe + 8, 4), (head + 64, 4)]; // when it was linked, and the sum over the file
    let in_file = |rva: usize| {
        (0..n16(b, pe + 6)).map(|k| sections + k * 40).find_map(|s| {
            let from = n32(b, s + 12) as usize;
            (rva >= from && rva < from + n32(b, s + 16) as usize).then(|| rva - from + n32(b, s + 20) as usize)
        })
    };
    let (debug, len) = (n32(b, head + 160) as usize, n32(b, head + 164) as usize);
    if debug != 0 {
        for e in (0..len / 28).map(|k| k * 28).filter_map(|k| Some(in_file(debug)? + k)) {
            out.extend([(e + 4, 4), (n32(b, e + 24) as usize, n32(b, e + 16) as usize)]);
        }
    }
    Some(out)
}
