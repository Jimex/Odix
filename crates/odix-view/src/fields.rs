//! Which strings of an entry are text, HTML or the names of entries: the three lists of JSON
//! Pointers in META `json`. `*` is any one field or item, `**` any number of levels, also none.

use crate::json::{self, Json};
use crate::{Error, Result};

#[derive(Clone, Debug, PartialEq)]
enum Step {
    Name(String),
    Any,
    AnyDepth,
}

#[derive(Clone, Debug)]
struct Pointer {
    text: String,
    steps: Vec<Step>,
}

/// More steps than an entry has levels, and than the bits of a [`State`].
const MAX_STEPS: usize = 63;

/// The steps of each pointer that may come next, as bits; the bit after the last one says that the
/// pointer names this place.
type State = Vec<u64>;

impl Pointer {
    fn new(text: &str) -> Result<Pointer> {
        let bad = |why: &str| Error::Fields(format!("the pointer {text:?} {why}"));
        let mut steps = Vec::new();
        if !text.is_empty() {
            let rest = text.strip_prefix('/').ok_or_else(|| bad("must start with /"))?;
            for s in rest.split('/') {
                steps.push(match s {
                    "*" => Step::Any,
                    "**" => Step::AnyDepth,
                    s if s.contains('*') => return Err(bad("has a * inside a name; write ~2 for the character")),
                    s => {
                        let mut name = String::new();
                        let mut it = s.chars();
                        while let Some(c) = it.next() {
                            name.push(match c {
                                '~' => match it.next() {
                                    Some('0') => '~',
                                    Some('1') => '/',
                                    Some('2') => '*',
                                    _ => return Err(bad("has a ~ without 0, 1 or 2 after it")),
                                },
                                c => c,
                            });
                        }
                        Step::Name(name)
                    }
                });
            }
        }
        if steps.len() > MAX_STEPS {
            return Err(bad("is too long"));
        }
        Ok(Pointer { text: text.to_owned(), steps })
    }

    /// `**` may also be nothing, so what follows it may come next too.
    fn close(&self, mut s: u64) -> u64 {
        for (i, step) in self.steps.iter().enumerate() {
            if s >> i & 1 == 1 && *step == Step::AnyDepth {
                s |= 2 << i;
            }
        }
        s
    }

    fn go(&self, state: u64, name: &str) -> u64 {
        let mut next = 0;
        for (i, step) in self.steps.iter().enumerate().filter(|(i, _)| state >> i & 1 == 1) {
            match step {
                Step::AnyDepth => next |= 1 << i,
                Step::Any => next |= 2 << i,
                Step::Name(n) if n == name => next |= 2 << i,
                Step::Name(_) => {}
            }
        }
        self.close(next)
    }

    fn is_here(&self, state: u64) -> bool {
        state >> self.steps.len() & 1 == 1
    }
}

/// What a string is, by the lists.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Use {
    pub no_search: bool,
    pub markup: bool,
    pub word: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Fields {
    /// The pointers of the three lists, one after the other, and where the second and third start.
    pointers: Vec<Pointer>,
    markup_from: usize,
    words_from: usize,
}

impl Fields {
    pub fn new(no_search: &[String], markup: &[String], words: &[String]) -> Result<Fields> {
        let pointers = no_search.iter().chain(markup).chain(words).map(|p| Pointer::new(p)).collect::<Result<Vec<_>>>()?;
        Ok(Fields { pointers, markup_from: no_search.len(), words_from: no_search.len() + markup.len() })
    }

    pub fn len(&self) -> usize {
        self.pointers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pointers.is_empty()
    }

    /// A pointer by its number, as [`Fields::check`] marks them, with the name of its list.
    pub fn name(&self, i: usize) -> (&'static str, &str) {
        let list = if i < self.markup_from { "no_search" } else if i < self.words_from { "markup" } else { "words" };
        (list, &self.pointers[i].text)
    }

    /// Calls `f` with every string of an entry, in its order, what it is and where it is.
    pub fn strings<'j>(&self, entry: &'j Json, f: &mut dyn FnMut(&'j str, Use, &Place)) {
        let state: State = self.pointers.iter().map(|p| p.close(1)).collect();
        self.walk(entry, &state, &Place { up: None, name: "", fields: self, state: &state }, Use::default(), f);
    }

    fn walk<'j>(&self, j: &'j Json, state: &State, place: &Place, above: Use, f: &mut dyn FnMut(&'j str, Use, &Place)) {
        // `no_search` and `markup` count for everything inside too, `words` only here.
        let here = |a: usize, b: usize| (a..b).any(|i| self.pointers[i].is_here(state[i]));
        let used = Use {
            no_search: above.no_search || here(0, self.markup_from),
            markup: above.markup || here(self.markup_from, self.words_from),
            word: here(self.words_from, self.pointers.len()),
        };
        let mut go = |name: &str, x: &'j Json| {
            let next: State = self.pointers.iter().zip(state).map(|(p, &s)| if s == 0 { 0 } else { p.go(s, name) }).collect();
            self.walk(x, &next, &Place { up: Some(place), name, fields: self, state: &next }, used, f);
        };
        match j {
            Json::String(s) => f(s, used, place),
            Json::List(l) => l.iter().enumerate().for_each(|(i, x)| go(&i.to_string(), x)),
            Json::Object(o) => o.iter().for_each(|(k, x)| go(k, x)),
            _ => {}
        }
    }

    /// The text of an entry as its author typed it, with other strings where `f` gives one. Nothing
    /// else changes, not even white space. `None` when `f` gives none.
    pub fn map_strings(&self, text: &str, f: &mut dyn FnMut(&str, Use) -> Option<String>) -> Result<Option<String>> {
        let entry = json::parse(text)?;
        let places = json::string_values(text);
        let (mut out, mut from, mut n) = (String::new(), 0, 0);
        self.strings(&entry, &mut |s, u, _| {
            let at = &places[n];
            n += 1;
            if let Some(new) = f(s, u) {
                out.push_str(&text[from..at.start]);
                out.push_str(&json::quote(&new));
                from = at.end;
            }
        });
        if from == 0 {
            return Ok(None);
        }
        out.push_str(&text[from..]);
        Ok(Some(out))
    }

    /// The text of an entry for search. `strip` takes the text out of HTML.
    pub fn text(&self, entry: &Json, strip: &dyn Fn(&str, &mut String), out: &mut String) {
        let mut part = String::new();
        self.strings(entry, &mut |s, u, _| {
            if u.no_search {
                return;
            }
            let t = if u.markup {
                part.clear();
                strip(&crate::markup::bare(s), &mut part);
                &part
            } else {
                s
            };
            // Strings stand apart, but a space that is there already is enough, so that a pattern
            // with one space finds what nodes make of a sentence.
            if !out.is_empty() && !out.ends_with(char::is_whitespace) && !t.starts_with(char::is_whitespace) {
                out.push(' ');
            }
            out.push_str(t);
        });
    }

    /// Looks for what a build refuses: a string that is HTML and a word at once, and HTML
    /// that doesn't stand by itself. Marks in `used` the pointers that name something in this entry.
    pub fn check(&self, entry: &Json, used: &mut [bool]) -> Result<()> {
        self.mark(entry, &self.pointers.iter().map(|p| p.close(1)).collect(), used);
        let mut error = None;
        self.strings(entry, &mut |s, u, place| {
            if error.is_some() {
                return;
            }
            if u.markup && u.word {
                let list = |a: usize, b: usize| place.first_pointer(a, b).unwrap_or("");
                error = Some(Error::Fields(format!(
                    "{} is in markup (by {:?}) and in words (by {:?}); a string can't be HTML and the name of an entry at once",
                    place.path(),
                    list(self.markup_from, self.words_from),
                    list(self.words_from, self.pointers.len()),
                )));
            } else if u.markup {
                if let Err(e) = crate::check_markup(s) {
                    error = Some(Error::Fields(format!("{}: {e}", place.path())));
                }
            }
        });
        error.map_or(Ok(()), Err)
    }

    fn mark(&self, j: &Json, state: &State, used: &mut [bool]) {
        for (i, p) in self.pointers.iter().enumerate() {
            used[i] |= p.is_here(state[i]);
        }
        let mut go = |name: &str, x: &Json| {
            let next: State = self.pointers.iter().zip(state).map(|(p, &s)| p.go(s, name)).collect();
            if next.iter().any(|&s| s != 0) {
                self.mark(x, &next, used);
            }
        };
        match j {
            Json::List(l) => l.iter().enumerate().for_each(|(i, x)| go(&i.to_string(), x)),
            Json::Object(o) => o.iter().for_each(|(k, x)| go(k, x)),
            _ => {}
        }
    }
}

/// Where a string is in its entry.
pub struct Place<'a> {
    up: Option<&'a Place<'a>>,
    name: &'a str,
    fields: &'a Fields,
    state: &'a State,
}

impl Place<'_> {
    /// As a JSON Pointer.
    pub fn path(&self) -> String {
        match self.up {
            None => String::new(),
            Some(up) => format!("{}/{}", up.path(), self.name.replace('~', "~0").replace('/', "~1")),
        }
    }

    /// The first of these pointers that names this place or one around it.
    fn first_pointer(&self, a: usize, b: usize) -> Option<&str> {
        let here = (a..b).find(|&i| self.fields.pointers[i].is_here(self.state[i])).map(|i| self.fields.pointers[i].text.as_str());
        here.or_else(|| self.up?.first_pointer(a, b))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::parse;

    fn list(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    /// Takes out tags; enough for these tests.
    fn strip(s: &str, out: &mut String) {
        let mut inside = false;
        for c in s.chars() {
            match c {
                '<' => inside = true,
                '>' => inside = false,
                c if !inside => out.push(c),
                _ => {}
            }
        }
    }

    #[test]
    fn the_three_lists() {
        let e = parse(r#"{"id":"s1","definition":"to <b>run</b>","year":1984,"see":["walk","run#v"],"ref":"walk","nodes":["to ",{"b":"run"},{"entry":"race"}],"img":{"file":"a.jpg","caption":"A runner"},"hidden":{"note":"<i>x</i>"},"*":"star","a/b":"slash","q":{"id":["s2",{"x":"s3"}]}}"#).unwrap();
        let f = Fields::new(&list(&["/**/id", "/img/file", "/ref", "/hidden"]), &list(&["/definition", "/hidden/note"]), &list(&["/see/*", "/ref", "/**/entry"])).unwrap();
        let mut got = Vec::new();
        f.strings(&e, &mut |s, u, p| got.push(format!("{} {}{}{} {s}", p.path(), u8::from(!u.no_search), u8::from(u.markup), u8::from(u.word))));
        assert_eq!(
            got,
            ["/id 000 s1", "/definition 110 to <b>run</b>", "/see/0 101 walk", "/see/1 101 run#v", "/ref 001 walk", "/nodes/0 100 to ", "/nodes/1/b 100 run", "/nodes/2/entry 101 race", "/img/file 000 a.jpg",
             "/img/caption 100 A runner", "/hidden/note 010 <i>x</i>", "/* 100 star", "/a~1b 100 slash", "/q/id/0 000 s2", "/q/id/1/x 000 s3"]
        );
        let mut t = String::new();
        f.text(&e, &strip, &mut t);
        assert_eq!(t, "to run walk run#v to run race A runner star slash");
        let mut used = vec![false; f.len()];
        f.check(&e, &mut used).unwrap();
        assert!(used.iter().all(|&u| u));
    }

    #[test]
    fn pointers() {
        let e = parse(r#"{"a":{"b":{"a":"x"}},"*":"s","~":"t","l":[["p","q"],["r"]]}"#).unwrap();
        for (p, want) in [
            ("", ""), ("/a", ""), ("/a/b/a", "x"), ("/**/a", "x"), ("/**", "xstpqr"), ("/a/**", "x"), ("/**/b/**/a", "x"), ("/~2", "s"), ("/~0", "t"), ("/*", "st"), ("/l/*/*", "pqr"),
            ("/l/0/*", "pq"), ("/l/*/0", "pr"), ("/l/00", ""), ("/b", ""), ("/a/a", ""), ("/**/**/a", "x"),
        ] {
            let f = Fields::new(&[], &[], &list(&[p])).unwrap();
            let mut got = String::new();
            f.strings(&e, &mut |s, u, _| if u.word { got.push_str(s) });
            assert_eq!(got, want, "{p}");
        }
        for p in ["a", "/a*", "/~", "/~3", "/**x", &"/a".repeat(64)] {
            assert!(Fields::new(&[], &[], &list(&[p])).is_err(), "{p}");
        }
    }

    #[test]
    fn strings_take_the_place_of_others() {
        let text = "{ \"see\" : [\"a\", \"b\\\"\\\\\" ,{\"a\":\"a\"}],\n\t\"n\": 1.10, \"t\":\"\\u00e9\" }\r\n";
        let f = Fields::new(&[], &[], &list(&["/see/*"])).unwrap();
        let new = f.map_strings(text, &mut |s, u| u.word.then(|| format!("{s}é\"\\/\n\u{1}"))).unwrap().unwrap();
        assert_eq!(new, "{ \"see\" : [\"aé\\\"\\\\/\\n\\u0001\", \"b\\\"\\\\é\\\"\\\\/\\n\\u0001\" ,{\"a\":\"a\"}],\n\t\"n\": 1.10, \"t\":\"\\u00e9\" }\r\n");
        assert!(parse(&new).is_ok());
        assert_eq!(f.map_strings(text, &mut |_, _| None), Ok(None));
        assert!(f.map_strings("{\"see\": [\"a\"]", &mut |_, _| None).is_err());
    }

    #[test]
    fn what_a_build_refuses() {
        let e = parse(r#"{"n":[{"entry":"<b>x</b>"}],"t":"<b>y"}"#).unwrap();
        let check = |no: &[&str], m: &[&str], w: &[&str]| {
            let f = Fields::new(&list(no), &list(m), &list(w)).unwrap();
            let mut used = vec![false; f.len()];
            f.check(&e, &mut used).map(|_| used).map_err(|e| e.to_string())
        };
        let err = check(&["/n"], &["/n"], &["/**/entry"]).unwrap_err();
        assert!(err.starts_with("/n/0/entry is in markup (by \"/n\") and in words (by \"/**/entry\")"), "{err}");
        assert_eq!(check(&[], &["/t"], &[]).unwrap_err(), "/t: <b> isn't closed");
        assert_eq!(check(&["/none"], &["/n"], &["/n/0", "/t"]), Ok(vec![false, true, true, true]));
    }
}
