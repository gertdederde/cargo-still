//! A 128 bit fingerprint, made of two SipHash runs from the standard library.
use std::hash::{DefaultHasher, Hasher};

#[derive(Clone)]
pub struct Sum(DefaultHasher, DefaultHasher);

impl Sum {
    pub fn new() -> Sum {
        let mut second = DefaultHasher::new();
        second.write_u64(0x5354_494c_4c31);
        Sum(DefaultHasher::new(), second)
    }
    pub fn put(&mut self, bytes: &[u8]) {
        for h in [&mut self.0, &mut self.1] {
            h.write_u64(bytes.len() as u64);
            h.write(bytes);
        }
    }
    pub fn num(&mut self, n: u64) {
        self.0.write_u64(n);
        self.1.write_u64(n);
    }
    pub fn end(&self) -> String {
        format!("{:016x}{:016x}", self.0.finish(), self.1.finish())
    }
    pub fn of(bytes: &[u8]) -> String {
        let mut s = Sum::new();
        s.put(bytes);
        s.end()
    }
}
