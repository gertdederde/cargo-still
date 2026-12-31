//! What was seen while a test ran.
use std::collections::HashSet;

#[derive(Default, PartialEq)]
pub enum Words {
    #[default]
    Seen,
    /// The doors for words of the environment were not found: then all words count.
    Unseen,
}
#[derive(Default)]
pub struct Seen {
    pub ok: bool,
    /// For each function: did the test go into it?
    pub hit: Vec<bool>,
    /// In the order they came, each once: `r` a file read, `s` looked at, `l` a folder listed, `k` a link read, `w` changed or made, `W` changed while its old content counts, `e` a word of the environment.
    pub rows: Vec<(char, String)>,
    pub known: HashSet<(char, String)>,
    pub words: Words,
    /// Why this run cannot be trusted to tell all: then the test is never left out.
    pub lost: Option<&'static str>,
}
impl Seen {
    pub fn row(&mut self, kind: char, what: &str) {
        let row = (kind, what.to_string());
        if self.known.insert(row.clone()) {
            self.rows.push(row);
        }
    }
    pub fn lost(&mut self, why: &'static str) {
        self.lost.get_or_insert(why);
    }
}
