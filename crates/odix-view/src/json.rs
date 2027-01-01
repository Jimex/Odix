//! Reading JSON by the rules `odix-json-1`. A value keeps its numbers as they are written and its
//! fields in their order, which a general library doesn't.

use std::borrow::Cow;
use std::collections::HashSet;
use std::ops::Range;

use crate::{Error, Result};

/// Objects and lists inside one another.
pub const MAX_DEPTH: usize = 128;

#[derive(Clone, Debug, PartialEq)]
pub enum Json<'a> {
    Null,
    Bool(bool),
    /// As it is written.
    Number(&'a str),
    String(Cow<'a, str>),
    List(Vec<Json<'a>>),
    Object(Vec<(Cow<'a, str>, Json<'a>)>),
}

/// Reads an entry: one object, and nothing after it but white space.
pub fn parse(s: &str) -> Result<Json<'_>> {
    let mut p = Parser { s, b: s.as_bytes(), i: 0, depth: 0 };
    p.space();
    if p.b.get(p.i) != Some(&b'{') {
        return p.fail("an entry must be an object, { … }");
    }
    let v = p.value()?;
    p.space();
    if p.i != s.len() {
        return p.fail("there is more after the end of the entry");
    }
    Ok(v)
}

/// The normal form of an entry: without the white space between tokens, every token as it is.
pub fn normalize(s: &str) -> Result<String> {
    parse(s)?;
    Ok(without_space(s))
}

/// Whether an entry that [`parse`] accepts is in its normal form.
pub fn is_compact(s: &str) -> bool {
    without_space(s).len() == s.len()
}

/// `s` must be JSON.
fn without_space(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let (mut from, mut i) = (0, 0);
    while i < b.len() {
        match b[i] {
            b' ' | b'\t' | b'\n' | b'\r' => {
                out.push_str(&s[from..i]);
                i += 1;
                from = i;
            }
            b'"' => {
                i += 1;
                while b[i] != b'"' {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    out.push_str(&s[from..]);
    out
}

/// An entry laid out for an editor: each field and item on a line of its own, `indent` spaces (at
/// most 16) for each level. Every token stays as it is, so the [`normalize`]d text is the same as before.
pub fn format(s: &str, indent: usize) -> Result<String> {
    let s = normalize(s)?;
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len() * 2);
    let line = |level: usize, out: &mut String| {
        out.push('\n');
        out.push_str(&" ".repeat(level * indent.min(16)));
    };
    let (mut level, mut i) = (0, 0);
    while i < b.len() {
        let from = i;
        i += 1;
        match b[from] {
            b'{' | b'[' if matches!(b[i], b'}' | b']') => {
                i += 1;
                out.push_str(&s[from..i]);
            }
            c @ (b'{' | b'[') => {
                level += 1;
                out.push(char::from(c));
                line(level, &mut out);
            }
            c @ (b'}' | b']') => {
                level -= 1;
                line(level, &mut out);
                out.push(char::from(c));
            }
            b',' => {
                out.push(',');
                line(level, &mut out);
            }
            b':' => out.push_str(": "),
            b'"' => {
                while b[i] != b'"' {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
                i += 1;
                out.push_str(&s[from..i]);
            }
            _ => {
                while !matches!(b[i], b',' | b'}' | b']') {
                    i += 1;
                }
                out.push_str(&s[from..i]);
            }
        }
    }
    Ok(out)
}

/// Where the strings of an entry that are values stand, with their quotes, in their order: the one in
/// which [`crate::Fields::strings`] gives them. `s` must be JSON.
pub(crate) fn string_values(s: &str) -> Vec<Range<usize>> {
    let b = s.as_bytes();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < b.len() {
        if b[i] != b'"' {
            i += 1;
            continue;
        }
        let from = i;
        i += 1;
        while b[i] != b'"' {
            i += if b[i] == b'\\' { 2 } else { 1 };
        }
        i += 1;
        let next = b[i..].iter().find(|c| !matches!(c, b' ' | b'\t' | b'\n' | b'\r'));
        if next != Some(&b':') {
            out.push(from..i);
        }
    }
    out
}

/// A string as JSON, with no more escapes than it needs.
pub(crate) fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c < ' ' => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

struct Parser<'a> {
    s: &'a str,
    b: &'a [u8],
    i: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn fail<T>(&self, message: &str) -> Result<T> {
        self.fail_at(self.i, message)
    }

    fn fail_at<T>(&self, at: usize, message: &str) -> Result<T> {
        let mut at = at.min(self.s.len());
        while !self.s.is_char_boundary(at) {
            at -= 1;
        }
        let before = &self.s[..at];
        let line = before.rfind('\n').map_or(before, |n| &before[n + 1..]);
        Err(Error::Json { line: before.matches('\n').count() + 1, column: line.chars().count() + 1, message: message.into() })
    }

    fn space(&mut self) {
        while matches!(self.b.get(self.i), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.i += 1;
        }
    }

    fn value(&mut self) -> Result<Json<'a>> {
        match self.b.get(self.i) {
            Some(b'"') => Ok(Json::String(self.string()?)),
            Some(b'{') => self.nested(Self::object),
            Some(b'[') => self.nested(Self::list),
            Some(b'-' | b'0'..=b'9') => self.number(),
            _ => {
                for (word, v) in [("true", Json::Bool(true)), ("false", Json::Bool(false)), ("null", Json::Null)] {
                    if self.b[self.i..].starts_with(word.as_bytes()) {
                        self.i += word.len();
                        return Ok(v);
                    }
                }
                self.fail("a value is expected")
            }
        }
    }

    fn nested(&mut self, f: fn(&mut Self) -> Result<Json<'a>>) -> Result<Json<'a>> {
        if self.depth == MAX_DEPTH {
            return self.fail(&format!("more than {MAX_DEPTH} objects and lists inside one another"));
        }
        self.depth += 1;
        self.i += 1;
        self.space();
        let v = f(self);
        self.depth -= 1;
        v
    }

    fn object(&mut self) -> Result<Json<'a>> {
        let mut fields: Vec<(Cow<'a, str>, Json<'a>)> = Vec::new();
        // Only for an object with many fields.
        let mut seen: HashSet<Cow<'a, str>> = HashSet::new();
        if self.take(b'}') {
            return Ok(Json::Object(fields));
        }
        loop {
            if self.b.get(self.i) != Some(&b'"') {
                return self.fail("the name of a field is expected, in double quotes");
            }
            let at = self.i;
            let name = self.string()?;
            if fields.len() == 16 {
                seen.extend(fields.iter().map(|f| f.0.clone()));
            }
            let twice = if fields.len() < 16 { fields.iter().any(|f| f.0 == name) } else { !seen.insert(name.clone()) };
            if twice {
                return self.fail_at(at, &format!("the field {name:?} is there twice"));
            }
            self.space();
            if !self.take(b':') {
                return self.fail("a colon is expected after the name of a field");
            }
            let v = self.value()?;
            fields.push((name, v));
            self.space();
            if self.take(b'}') {
                return Ok(Json::Object(fields));
            }
            if !self.take(b',') {
                return self.fail("a comma or } is expected");
            }
        }
    }

    fn list(&mut self) -> Result<Json<'a>> {
        let mut items = Vec::new();
        if self.take(b']') {
            return Ok(Json::List(items));
        }
        loop {
            items.push(self.value()?);
            self.space();
            if self.take(b']') {
                return Ok(Json::List(items));
            }
            if !self.take(b',') {
                return self.fail("a comma or ] is expected");
            }
        }
    }

    /// Goes over `c`; after a comma or colon also over the white space behind it.
    fn take(&mut self, c: u8) -> bool {
        if self.b.get(self.i) != Some(&c) {
            return false;
        }
        self.i += 1;
        if matches!(c, b',' | b':') {
            self.space();
        }
        true
    }

    fn number(&mut self) -> Result<Json<'a>> {
        let from = self.i;
        let digits = |p: &mut Self| {
            let a = p.i;
            while matches!(p.b.get(p.i), Some(b'0'..=b'9')) {
                p.i += 1;
            }
            p.i - a
        };
        if self.b[self.i] == b'-' {
            self.i += 1;
        }
        let zero = self.b.get(self.i) == Some(&b'0');
        let whole = digits(self);
        let mut good = whole == 1 || (whole > 1 && !zero);
        if self.b.get(self.i) == Some(&b'.') {
            self.i += 1;
            good &= digits(self) > 0;
        }
        if matches!(self.b.get(self.i), Some(b'e' | b'E')) {
            self.i += 1;
            if matches!(self.b.get(self.i), Some(b'+' | b'-')) {
                self.i += 1;
            }
            good &= digits(self) > 0;
        }
        if !good || matches!(self.b.get(self.i), Some(b'.' | b'+' | b'-' | b'a'..=b'z' | b'A'..=b'Z')) {
            return self.fail_at(from, "this isn't a number as JSON writes them");
        }
        Ok(Json::Number(&self.s[from..self.i]))
    }

    fn hex(&self, at: usize) -> Option<u32> {
        let h = self.b.get(at..at + 4)?;
        h.iter().try_fold(0, |n, &c| Some(n * 16 + char::from(c).to_digit(16)?))
    }

    fn string(&mut self) -> Result<Cow<'a, str>> {
        self.i += 1;
        let mut from = self.i;
        let mut own: Option<String> = None;
        loop {
            match self.b.get(self.i) {
                None => return self.fail("a string isn't closed"),
                Some(b'"') => {
                    let rest = &self.s[from..self.i];
                    self.i += 1;
                    return Ok(match own {
                        None => rest.into(),
                        Some(mut o) => {
                            o.push_str(rest);
                            o.into()
                        }
                    });
                }
                Some(b'\\') => {
                    let c = self.escape()?;
                    let o = own.get_or_insert_with(String::new);
                    o.push_str(&self.s[from..c.0]);
                    o.push(c.1);
                    from = self.i;
                }
                Some(c) if *c < 32 => return self.fail("a line break, tab or control character in a string must be written as an escape, such as \\n"),
                _ => self.i += 1,
            }
        }
    }

    /// Where the escape starts, and its character.
    fn escape(&mut self) -> Result<(usize, char)> {
        let at = self.i;
        let c = match self.b.get(at + 1) {
            Some(c @ (b'"' | b'\\' | b'/')) => char::from(*c),
            Some(b'b') => '\u{8}',
            Some(b'f') => '\u{c}',
            Some(b'n') => '\n',
            Some(b'r') => '\r',
            Some(b't') => '\t',
            Some(b'u') => {
                let Some(mut n) = self.hex(at + 2) else { return self.fail("\\u needs four hexadecimal digits") };
                self.i += 4;
                if (0xD800..0xDC00).contains(&n) && self.b.get(at + 6..at + 8) == Some(b"\\u") {
                    if let Some(low) = self.hex(at + 8).filter(|l| (0xDC00..0xE000).contains(l)) {
                        n = 0x10000 + ((n - 0xD800) << 10) + (low - 0xDC00);
                        self.i += 6;
                    }
                }
                match char::from_u32(n) {
                    Some('\0') => return self.fail_at(at, "\\u0000 can't be in an entry"),
                    Some(c) => c,
                    None => return self.fail_at(at, "this is only half of a character (a surrogate pair)"),
                }
            }
            _ => return self.fail("this escape doesn't exist in JSON"),
        };
        self.i += 2;
        Ok((at, c))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_an_entry_may_not_be() {
        for (s, line, column) in [
            ("", 1, 1), ("[1]", 1, 1), ("\"a\"", 1, 1), ("\u{feff}{}", 1, 1), ("{} x", 1, 4), ("{}{}", 1, 3), ("{", 1, 2), ("{\"a\"", 1, 5), ("{\"a\":", 1, 6),
            ("{'a':1}", 1, 2), ("{a:1}", 1, 2), ("{\"a\":1,}", 1, 8), ("{\"a\":[1,]}", 1, 9), ("{\"a\":[1 2]}", 1, 9), ("{,}", 1, 2), ("{\"a\" 1}", 1, 6),
            ("{\"a\":1 /*x*/}", 1, 8), ("{\"a\":1}//x", 1, 8), ("{\"a\":NaN}", 1, 6), ("{\"a\":Infinity}", 1, 6), ("{\"a\":+1}", 1, 6), ("{\"a\":.5}", 1, 6),
            ("{\"a\":01}", 1, 6), ("{\"a\":-}", 1, 6), ("{\"a\":-01}", 1, 6), ("{\"a\":1.}", 1, 6), ("{\"a\":1e}", 1, 6), ("{\"a\":1e+}", 1, 6), ("{\"a\":0x1}", 1, 6), ("{\"a\":1.2.3}", 1, 6),
            ("{\"a\":truex}", 1, 10), ("{\"a\":True}", 1, 6), ("{\"a\":\"\\x\"}", 1, 7), ("{\"a\":\"\\u12g4\"}", 1, 7), ("{\"a\":\"\\u+123\"}", 1, 7), ("{\"a\":\"x\ny\"}", 1, 8), ("{\"a\":\"\t\"}", 1, 7), ("{\"a\":\"x}", 1, 9), ("{\"a\":\"\\", 1, 7),
            ("{\"a\":\"\\ud83d\"}", 1, 7), ("{\"a\":\"\\ude00\"}", 1, 7), ("{\"a\":\"\\ud83dx\"}", 1, 7), ("{\"a\":\"\\ud83d\\u0041\"}", 1, 7), ("{\"a\":\"\\u0000\"}", 1, 7),
            ("{\n  \"é\": 1,\n  \"b\": {\"é\": 1, \"\\u00e9\": 2}\n}", 3, 17), ("{\"a\":1,\"\\u0061\":2}", 1, 8), ("{\u{a0}}", 1, 2),
        ] {
            match parse(s) {
                Err(Error::Json { line: l, column: c, .. }) => assert_eq!((l, c), (line, column), "{s:?}: {}", parse(s).unwrap_err()),
                x => panic!("{s:?}: {x:?}"),
            }
        }
        let nested = |n: usize| format!("{}{}{}", "{\"a\":".repeat(n), "1", "}".repeat(n));
        assert!(parse(&nested(MAX_DEPTH)).is_ok() && parse(&nested(MAX_DEPTH + 1)).is_err());
        // Twice, also when there are many.
        let many = |last: &str| format!("{{{}{last}}}", (0..40).map(|i| format!("\"f{i}\":{i},")).collect::<String>());
        assert!(parse(&many("\"x\":1")).is_ok());
        for i in [0, 15, 16, 17, 39] {
            assert!(parse(&many(&format!("\"f{i}\":1"))).is_err(), "{i}");
        }
    }

    #[test]
    fn values() {
        let j = parse(" { \"a\" : [ 1.10 , -0, 1E+3 ], \"b\": \"\\ud83d\\ude00\\n\\/\\u00E9\", \"c\": {}, \"d\": [ ], \"e\": null, \"f\": true } ").unwrap();
        let Json::Object(f) = &j else { panic!() };
        assert_eq!(f[0].1, Json::List(vec![Json::Number("1.10"), Json::Number("-0"), Json::Number("1E+3")]));
        assert_eq!(f[1].1, Json::String("😀\n/é".into()));
        assert_eq!((&f[2].1, &f[3].1, &f[4].1, &f[5].1), (&Json::Object(vec![]), &Json::List(vec![]), &Json::Null, &Json::Bool(true)));
    }

    #[test]
    fn normal_form() {
        for (s, n) in [
            ("{ \"a\" : 1 }\r\n", "{\"a\":1}"),
            ("{\r\n\t\"b\": \"x  y\\\" , \\\\\",\n \"a\": [ 1.10, 11e-1 ] }", "{\"b\":\"x  y\\\" , \\\\\",\"a\":[1.10,11e-1]}"),
            ("{\"a\":\"\\u00e9 \\u00E9 é e\u{301} \\/ /\"}", "{\"a\":\"\\u00e9 \\u00E9 é e\u{301} \\/ /\"}"),
        ] {
            assert_eq!(normalize(s).unwrap(), n);
            assert_eq!(normalize(n).unwrap(), n);
            assert!(is_compact(n) && !is_compact(&format!("{n} ")));
        }
    }

    #[test]
    fn laid_out() {
        let s = " {\"a\" :[1.10,{\"b\":\"x, \\\"[{:\\u00e9\\\\\"} ,[ ], { }],\"é\":-0,\"n\":null}";
        let want = "{\n  \"a\": [\n    1.10,\n    {\n      \"b\": \"x, \\\"[{:\\u00e9\\\\\"\n    },\n    [],\n    {}\n  ],\n  \"é\": -0,\n  \"n\": null\n}";
        assert_eq!(super::format(s, 2).unwrap(), want);
        assert_eq!(super::format(want, 2).unwrap(), want);
        assert_eq!(super::format("{\"a\":{\"b\":1}}", 0).unwrap(), "{\n\"a\": {\n\"b\": 1\n}\n}");
        assert_eq!(super::format("{ }", 4).unwrap(), "{}");
        for n in [0, 1, 4, 99] {
            assert_eq!(normalize(&super::format(s, n).unwrap()).unwrap(), normalize(s).unwrap());
        }
        assert!(super::format("{\"a\":}", 2).is_err());
    }
}
