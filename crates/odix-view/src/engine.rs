//! The views of a dictionary, by the rules `odix-view-1`. MiniJinja does the work, but it gets only
//! what the rules name: the environment starts empty, and [`checked`] refuses the rest beforehand.
//!
//! The engine's own comparisons always give an answer, also for values that can't be compared, and
//! know no exact decimals. So it never gets one: [`checked`] turns each into a call of a filter of
//! ours, which compares by the rules or fails ([`Comparison`]).

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fmt::{self, Write as _};
use std::io;
use std::ops::Range;
use std::sync::Arc;

use minijinja::value::{Object, ObjectRepr, Value, ValueKind};
use minijinja::{filters, tests as is, AutoEscape, Environment, ErrorKind, Output, State, UndefinedBehavior};

use crate::json::{self, Json};
use crate::{number, Error, Result};

/// The view that every dictionary must have.
pub const ENTRY: &str = "entry.html";
/// Kept with the views for editors; no reader looks at it.
pub const SCHEMA: &str = "schema.json";

/// Whether a part is a view. Others are kept, but nothing here looks at them.
fn is_view(name: &str) -> bool {
    name.ends_with(".html")
}

/// The files of a dictionary's views, by name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Views(pub BTreeMap<String, String>);

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub steps: u64,
    pub html: usize,
    pub depth: usize,
}

impl Limits {
    pub const READER: Limits = Limits { steps: 20_000_000, html: 16 << 20, depth: 500 };
    /// For builds and editors: an entry that they accept must not fail in a reader whose engine
    /// counts a little differently.
    pub const BUILD: Limits = Limits { steps: Limits::READER.steps / 4, html: Limits::READER.html / 4, depth: 400 };
}

/// Compiled views. One serves many threads at once.
pub struct Engine {
    env: Environment<'static>,
    limits: Limits,
}

/// HTML that `markup` let through or `tojson` made. An object, so that anything but putting it out gives plain text.
#[derive(Debug)]
struct Markup(String);

impl Object for Markup {
    fn repr(self: &Arc<Self>) -> ObjectRepr {
        ObjectRepr::Plain
    }

    fn render(self: &Arc<Self>, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

fn bad(s: impl Into<String>) -> minijinja::Error {
    minijinja::Error::new(ErrorKind::InvalidOperation, s.into())
}

/// A value as text, the way it is put out.
fn text(v: &Value) -> std::result::Result<String, minijinja::Error> {
    match v.kind() {
        ValueKind::String => Ok(v.as_str().unwrap_or_default().to_owned()),
        ValueKind::Bool => Ok(if v.is_true() { "true" } else { "false" }.to_owned()),
        _ if number::written(v).is_some() => Ok(number::written(v).unwrap_or_default()),
        ValueKind::Undefined => Err(bad("the field doesn't exist; test it, or use default")),
        ValueKind::None => Err(bad("the field is null; test it first")),
        k => Err(bad(format!("a {k} can't be put out as text"))),
    }
}

/// Puts a value out: always escaped, unless it is [`Markup`].
fn put(out: &mut Output, _: &mut State, v: &Value) -> std::result::Result<(), minijinja::Error> {
    let failed = |e: fmt::Error| minijinja::Error::new(ErrorKind::WriteFailure, e.to_string());
    if let Some(m) = v.downcast_object_ref::<Markup>() {
        return out.write_str(&m.0).map_err(failed);
    }
    let mut s = String::new();
    match v.as_str() {
        Some(t) => crate::escape(t, &mut s),
        None => crate::escape(&text(v)?, &mut s),
    }
    out.write_str(&s).map_err(failed)
}

/// A name or path as a link has it: what would end it or start a fragment is encoded.
fn link(scheme: &str, v: &Value, keep_fragment: bool) -> std::result::Result<String, minijinja::Error> {
    Ok(link_of(scheme, &text(v)?, keep_fragment))
}

/// The link that the filter `entry_link` makes of a word.
pub fn entry_link(word: &str) -> String {
    link_of("entry://", word, true)
}

fn link_of(scheme: &str, t: &str, keep_fragment: bool) -> String {
    let mut out = String::with_capacity(scheme.len() + t.len());
    out.push_str(scheme);
    for c in t.chars() {
        match c {
            '#' if keep_fragment => out.push(c),
            '%' | '#' | '?' | '"' | '\'' | '<' | '>' | '\\' | '\0'..=' ' => _ = write!(out, "%{:02X}", c as u32),
            c => out.push(c),
        }
    }
    out
}

fn join(v: &Value, between: Option<String>, max: usize) -> std::result::Result<String, minijinja::Error> {
    let between = between.unwrap_or_default();
    let mut out = String::new();
    for (n, x) in v.try_iter()?.enumerate() {
        if n > 0 {
            out.push_str(&between);
        }
        out.push_str(&text(&x)?);
        if out.len() > max {
            return Err(bad("the joined text is too long"));
        }
    }
    Ok(out)
}

fn value(j: Json) -> Value {
    match j {
        Json::Null => Value::from(()),
        Json::Bool(b) => Value::from(b),
        Json::Number(n) => number::value(n),
        Json::String(s) => Value::from(&*s),
        Json::List(l) => Value::from(l.into_iter().map(value).collect::<Vec<Value>>()),
        Json::Object(o) => Value::from_pairs(o.into_iter().map(|(k, v)| (Value::from(&*k), value(v)))),
    }
}

/// The comparisons of the rules, and the filters that do them. No view can name these itself.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Comparison {
    Equal,
    NotEqual,
    Less,
    LessOrEqual,
    Greater,
    GreaterOrEqual,
    In,
    NotIn,
}

const COMPARISONS: [(Comparison, &str, &str); 8] = [
    (Comparison::Equal, "==", "__eq"),
    (Comparison::NotEqual, "!=", "__ne"),
    (Comparison::Less, "<", "__lt"),
    (Comparison::LessOrEqual, "<=", "__le"),
    (Comparison::Greater, ">", "__gt"),
    (Comparison::GreaterOrEqual, ">=", "__ge"),
    (Comparison::In, "in", "__in"),
    (Comparison::NotIn, "not in", "__not_in"),
];

/// Makes a number of its characters: for numbers in views that the engine would change.
const NUMBER: &str = "__number";

fn kind(v: &Value) -> &'static str {
    match v.kind() {
        _ if number::written(v).is_some() => "a number",
        ValueKind::Undefined => "a field that doesn't exist",
        ValueKind::None => "null",
        ValueKind::Bool => "true or false",
        ValueKind::String => "a text",
        ValueKind::Seq | ValueKind::Iterable => "a list",
        ValueKind::Map => "an object",
        _ => "HTML",
    }
}

type Compared<T> = std::result::Result<T, minijinja::Error>;

/// The order of two numbers; None when one of them is none.
fn numbers(state: &State, a: &Value, b: &Value) -> Compared<Option<Ordering>> {
    if a.kind() == ValueKind::Number && b.kind() == ValueKind::Number {
        // The engine's own are always integers here, and it compares those exactly.
        return Ok(Some(a.cmp(b)));
    }
    let (Some(a), Some(b)) = (number::written(a), number::written(b)) else { return Ok(None) };
    // About as long as that many instructions.
    state.consume_fuel(8 + (a.len() + b.len()) as u64 / 16)?;
    number::compare(&a, &b).map(Some).map_err(bad)
}

/// Equality: values of different kinds are never equal, so a text is no number.
fn equal(state: &State, a: &Value, b: &Value) -> Compared<bool> {
    if let Some(o) = numbers(state, a, b)? {
        return Ok(o.is_eq());
    }
    if let (Some(a), Some(b)) = (a.as_str(), b.as_str()) {
        state.consume_fuel(if a.len() == b.len() { a.len() as u64 / 64 } else { 0 })?;
        return Ok(a == b);
    }
    match (kind(a), kind(b)) {
        (x, y) if x != y => Ok(false),
        ("null" | "a field that doesn't exist", _) => Ok(true),
        ("true or false", _) => Ok(a.is_true() == b.is_true()),
        (x, _) => Err(bad(format!("{x} can't be compared with another one"))),
    }
}

fn order(state: &State, a: &Value, b: &Value) -> Compared<Ordering> {
    if let Some(o) = numbers(state, a, b)? {
        return Ok(o);
    }
    if let (Some(a), Some(b)) = (a.as_str(), b.as_str()) {
        state.consume_fuel(a.len().min(b.len()) as u64 / 64)?;
        return Ok(a.cmp(b));
    }
    Err(bad(format!("{} and {} have no order; only two numbers or two texts do", kind(a), kind(b))))
}

fn contains(state: &State, item: &Value, all: &Value) -> Compared<bool> {
    match (kind(all), item.as_str()) {
        ("a field that doesn't exist", _) => Ok(false),
        ("a list", _) => {
            for x in all.try_iter()? {
                state.consume_fuel(1)?;
                if equal(state, item, &x)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        ("a text", Some(i)) => {
            let all = all.as_str().unwrap_or_default();
            state.consume_fuel(all.len() as u64 / 64)?;
            Ok(all.contains(i))
        }
        ("an object", Some(_)) => Ok(all.get_item(item).is_ok_and(|v| !v.is_undefined())),
        (k, _) => Err(bad(format!("{} can't be looked for in {k}", kind(item)))),
    }
}

impl Comparison {
    fn of(self, state: &State, a: &Value, b: &Value) -> Compared<bool> {
        Ok(match self {
            Comparison::Equal => equal(state, a, b)?,
            Comparison::NotEqual => !equal(state, a, b)?,
            Comparison::Less => order(state, a, b)?.is_lt(),
            Comparison::LessOrEqual => order(state, a, b)?.is_le(),
            Comparison::Greater => order(state, a, b)?.is_gt(),
            Comparison::GreaterOrEqual => order(state, a, b)?.is_ge(),
            Comparison::In => contains(state, a, b)?,
            Comparison::NotIn => !contains(state, a, b)?,
        })
    }

    fn filter(self) -> &'static str {
        COMPARISONS.iter().find(|c| c.0 == self).map_or("", |c| c.2)
    }
}

/// A value as JSON that may stand in a script, and in an attribute in single quotes: numbers with the
/// characters of the entry, and no character that could end either.
fn to_json(v: &Value, max: usize, out: &mut String) -> Compared<()> {
    if out.len() > max {
        return Err(bad("the JSON is too long"));
    }
    if let Some(n) = number::written(v) {
        out.push_str(&n);
        return Ok(());
    }
    let string = |s: &str, out: &mut String| {
        out.push('"');
        for c in s.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                '\0'..='\x1f' | '<' | '>' | '&' | '\'' | '\u{7f}' | '\u{2028}' | '\u{2029}' => _ = write!(out, "\\u{:04x}", c as u32),
                c => out.push(c),
            }
        }
        out.push('"');
    };
    match v.kind() {
        ValueKind::None => out.push_str("null"),
        ValueKind::Bool => out.push_str(if v.is_true() { "true" } else { "false" }),
        ValueKind::String => string(v.as_str().unwrap_or_default(), out),
        ValueKind::Seq | ValueKind::Iterable => {
            out.push('[');
            for (i, x) in v.try_iter()?.enumerate() {
                if i > 0 {
                    out.push(',');
                }
                to_json(&x, max, out)?;
            }
            out.push(']');
        }
        ValueKind::Map => {
            out.push('{');
            for (i, k) in v.try_iter()?.enumerate() {
                if i > 0 {
                    out.push(',');
                }
                string(&text(&k)?, out);
                out.push(':');
                to_json(&v.get_item(&k)?, max, out)?;
            }
            out.push('}');
        }
        ValueKind::Undefined => return Err(bad("the field doesn't exist; test it, or use default")),
        _ => return Err(bad("HTML can't be made into JSON")),
    }
    Ok(())
}

/// Collects the HTML up to the limit.
struct Html {
    out: Vec<u8>,
    max: usize,
}

impl io::Write for Html {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        if self.out.len() + b.len() > self.max {
            return Err(io::Error::other(format!("the HTML of the entry is over {} MB", self.max >> 20)));
        }
        self.out.extend_from_slice(b);
        Ok(b.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// An engine's error with its causes; it names the view and line itself.
fn message(e: &dyn std::error::Error) -> String {
    let mut s = e.to_string();
    let mut e = e.source();
    while let Some(x) = e {
        let t = x.to_string();
        if !s.contains(&t) {
            s = format!("{s}: {t}");
        }
        e = x.source();
    }
    s
}

impl Engine {
    /// Checks and compiles the views.
    pub fn new(views: &Views, limits: Limits) -> Result<Engine> {
        let fail = |s: String| Err(Error::View(s));
        if !views.0.contains_key(ENTRY) {
            return fail(format!("the views have no {ENTRY}"));
        }
        let mut env = Environment::empty();
        env.set_auto_escape_callback(|_| AutoEscape::None);
        env.set_formatter(put);
        env.set_undefined_behavior(UndefinedBehavior::Chainable);
        env.set_recursion_limit(limits.depth);
        env.set_fuel(Some(limits.steps));
        env.add_filter("items", filters::items);
        env.add_filter("length", filters::length);
        env.add_filter("first", filters::first);
        env.add_filter("last", filters::last);
        env.add_filter("default", filters::default);
        let max = limits.html;
        env.add_filter("join", move |v: &Value, between: Option<String>| join(v, between, max));
        env.add_filter("entry_link", |v: &Value| link("entry://", v, true));
        env.add_filter("res", |v: &Value| link("res://", v, false));
        env.add_filter("markup", |v: &Value| {
            let s = text(v)?;
            crate::markup::check_markup(&s).map_err(|e| bad(e.to_string()))?;
            Ok::<_, minijinja::Error>(Value::from_object(Markup(s)))
        });
        env.add_filter("tojson", move |state: &State, v: &Value| {
            let mut out = String::new();
            to_json(v, max, &mut out)?;
            state.consume_fuel(out.len() as u64 / 16)?;
            Ok::<_, minijinja::Error>(Value::from_object(Markup(out)))
        });
        for (c, _, filter) in COMPARISONS {
            env.add_filter(filter, move |state: &State, a: &Value, b: &Value| c.of(state, a, b));
        }
        env.add_filter(NUMBER, |n: &str| number::value(n));
        env.add_test("defined", is::is_defined);
        env.add_test("string", is::is_string);
        env.add_test("sequence", is::is_sequence);
        env.add_test("mapping", is::is_mapping);
        for (name, src) in &views.0 {
            if !is_view(name) {
                continue;
            }
            let src = checked(src, views).map_err(|e| Error::View(format!("{name}: {e}")))?;
            env.add_template_owned(name.clone(), src).map_err(|e| Error::View(message(&e)))?;
        }
        Ok(Engine { env, limits })
    }

    /// An entry's HTML.
    pub fn html(&self, headword: &str, body: &str) -> Result<String> {
        self.html_of(headword, json::parse(body)?)
    }

    /// [`Engine::html`] of an entry that was read already.
    pub fn html_of(&self, headword: &str, entry: Json) -> Result<String> {
        let ctx = Value::from_pairs([("entry", value(entry)), ("headword", Value::from(headword))]);
        let mut html = Html { out: Vec::new(), max: self.limits.html };
        let done = self.env.get_template(ENTRY).and_then(|t| t.render_captured_to(ctx, &mut html).map(drop));
        done.map_err(|e| Error::View(message(&e)))?;
        String::from_utf8(html.out).map_err(|e| Error::View(e.to_string()))
    }
}

const TAGS: [&str; 10] = ["if", "elif", "else", "endif", "for", "endfor", "set", "with", "endwith", "include"];
const FILTERS: [&str; 10] = ["markup", "tojson", "entry_link", "res", "items", "join", "length", "first", "last", "default"];
const TESTS: [&str; 4] = ["defined", "string", "sequence", "mapping"];
/// Words that may stand before a parenthesis without calling anything.
const WORDS: [&str; 5] = ["and", "or", "not", "if", "else"];

#[derive(Debug, PartialEq)]
enum Token<'a> {
    Word(&'a str),
    Text(&'a str),
    Number(&'a str),
    Compare(Comparison),
    Sign(char),
}

type Tokens<'a> = (Vec<Token<'a>>, Vec<Range<usize>>);

/// The tokens of a tag or expression up to `end`, with their places, and where the source goes on.
/// The sign before `end` that takes away white space isn't among them.
fn tokens<'a>(s: &'a str, end: &str) -> std::result::Result<(Tokens<'a>, usize), String> {
    let mut out: Vec<Token> = Vec::new();
    let mut at: Vec<Range<usize>> = Vec::new();
    let mut i = 0;
    while let Some(c) = s[i..].chars().next() {
        if s[i..].starts_with(end) {
            if matches!(out.last(), Some(Token::Sign('-' | '+'))) && at.last().is_some_and(|a| a.end == i) {
                out.pop();
                at.pop();
            }
            return Ok(((out, at), i + end.len()));
        }
        let from = i;
        i += c.len_utf8();
        if c == '"' || c == '\'' {
            loop {
                match s[i..].chars().next() {
                    None => return Err("a text in quotes isn't closed".into()),
                    Some('\\') => i += 1 + s[i + 1..].chars().next().map_or(0, char::len_utf8),
                    Some(x) => {
                        i += x.len_utf8();
                        if x == c {
                            break;
                        }
                    }
                }
            }
            out.push(Token::Text(&s[from + 1..i - 1]));
        } else if c.is_ascii_digit() && out.last() != Some(&Token::Sign('.')) {
            // A minus belongs to the number where no value stands before it.
            let minus = matches!(out.last(), Some(Token::Sign('-'))) && at.last().is_some_and(|a| a.end == from) && !ends_value(out.iter().rev().nth(1));
            let start = if minus { from - 1 } else { from };
            i = from + number_len(&s[from..]);
            if !matches!(crate::json::parse(&format!("{{\"n\":{}}}", &s[start..i])), Ok(Json::Object(_))) {
                return Err(format!("{} isn't a number as JSON writes them", &s[start..i]));
            }
            if minus {
                out.pop();
                at.pop();
            }
            out.push(Token::Number(&s[start..i]));
            at.push(start..i);
            continue;
        } else if c.is_alphanumeric() || c == '_' {
            i += s[i..].find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(s.len() - i);
            let field = out.last() == Some(&Token::Sign('.'));
            match &s[from..i] {
                "in" if !field && out.last() == Some(&Token::Word("not")) && out.iter().rev().nth(1) != Some(&Token::Sign('.')) => {
                    out.pop();
                    out.push(Token::Compare(Comparison::NotIn));
                    if let Some(a) = at.last_mut() {
                        a.end = i;
                    }
                    continue;
                }
                "in" if !field => out.push(Token::Compare(Comparison::In)),
                w => out.push(Token::Word(w)),
            }
        } else if c.is_whitespace() {
            continue;
        } else if let Some((c, sign, _)) = [1, 3, 5, 0, 2, 4].map(|n| COMPARISONS[n]).into_iter().find(|c| s[from..].starts_with(c.1)) {
            i = from + sign.len();
            out.push(Token::Compare(c));
        } else {
            out.push(Token::Sign(c));
        }
        at.push(from..i);
    }
    Err(format!("{end} is missing"))
}

fn number_len(s: &str) -> usize {
    let b = s.as_bytes();
    let run = |mut i: usize| {
        while b.get(i).is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_') {
            i += 1;
        }
        i
    };
    let mut i = run(0);
    if b.get(i) == Some(&b'.') && b.get(i + 1).is_some_and(u8::is_ascii_digit) {
        i = run(i + 1);
    }
    if matches!(b[i - 1], b'e' | b'E') && matches!(b.get(i), Some(b'+' | b'-')) && b.get(i + 1).is_some_and(u8::is_ascii_digit) {
        i = run(i + 1);
    }
    i
}

/// Whether a value may end with this token, so that a minus after it would take something away.
fn ends_value(t: Option<&Token>) -> bool {
    match t {
        Some(Token::Word(w)) => !WORDS.contains(w),
        Some(Token::Text(_) | Token::Number(_) | Token::Sign(')' | ']')) => true,
        _ => false,
    }
}

/// The source as the engine gets it. Refuses what isn't in the rules, with the line. Lines stay
/// where they are.
fn checked(src: &str, views: &Views) -> std::result::Result<String, String> {
    let mut out = String::with_capacity(src.len() + 64);
    let mut i = 0;
    while let Some(p) = src[i..].find('{') {
        out.push_str(&src[i..i + p]);
        i += p;
        let start = i;
        let fail = |s: String| Err(format!("line {}: {s}", src[..start].matches('\n').count() + 1));
        let rest = &src[i + 1..];
        if rest.starts_with('#') {
            match rest.find("#}") {
                Some(e) => i += 1 + e + 2,
                None => return fail("a comment isn't closed".into()),
            }
            out.push_str(&src[start..i]);
        } else if rest.starts_with('{') || rest.starts_with('%') {
            let tag = rest.starts_with('%');
            let inner = &rest[1..];
            let trim = usize::from(inner.starts_with(['-', '+']));
            let inner = &inner[trim..];
            let ((t, at), len) = match tokens(inner, if tag { "%}" } else { "}}" }) {
                Ok(x) => x,
                Err(e) => return fail(e),
            };
            i += 2 + trim + len;
            if let Err(e) = if tag { check_tag(&t, views) } else { check_expression(&t) } {
                return fail(e);
            }
            // `for x in …`: this `in` compares nothing.
            let skip = if t.first() == Some(&Token::Word("for")) { t.iter().position(|x| *x == Token::Compare(Comparison::In)).map_or(0, |n| n + 1) } else { usize::from(tag) };
            let from = skip.checked_sub(1).map_or(0, |n| at[n].end);
            out.push_str(&src[start..start + 2 + trim + from]);
            let mut w = Writer { src: inner, t: &t, at: &at, n: skip, from };
            match w.level(None) {
                Ok(s) => out.push_str(&s),
                Err(e) => return fail(e),
            }
            out.push_str(&inner[w.from..len]);
        } else {
            i += 1;
            out.push('{');
        }
    }
    out.push_str(&src[i..]);
    Ok(out)
}

/// Writes an expression with its comparisons as filters: `a < b` as `(a)|__lt(b)`.
struct Writer<'a> {
    src: &'a str,
    t: &'a [Token<'a>],
    at: &'a [Range<usize>],
    n: usize,
    /// What stands before this is written.
    from: usize,
}

impl Writer<'_> {
    /// Up to the bracket `end`, or to the end of the tag.
    fn level(&mut self, end: Option<char>) -> std::result::Result<String, String> {
        let (mut out, mut left, mut value) = (String::new(), None::<(String, Comparison)>, String::new());
        loop {
            let token = self.t.get(self.n);
            let field = self.n > 0 && self.t[self.n - 1] == Token::Sign('.');
            let after_is = self.n > 0 && self.t[self.n - 1] == Token::Word("is");
            let compares = match token {
                Some(Token::Compare(c)) => Some(*c),
                _ => None,
            };
            let closes = matches!(token, None | Some(Token::Sign(')' | ']')));
            let ends = closes || compares.is_some() || match token {
                Some(Token::Word(w)) => !field && !after_is && WORDS.contains(w),
                Some(Token::Sign(c)) => matches!(c, ',' | ':' | '='),
                _ => false,
            };
            if ends {
                let last = std::mem::take(&mut value);
                if (left.is_some() || compares.is_some()) && last.trim().is_empty() {
                    return Err("a comparison needs a value on both sides".into());
                }
                match (left.take(), compares) {
                    (Some(_), Some(_)) => return Err("only two values can be compared at a time; use and".into()),
                    (None, Some(c)) => left = Some((last, c)),
                    (None, None) => out.push_str(&last),
                    (Some((a, c)), None) => _ = write!(out, " ({})|{}({})", a, c.filter(), last),
                }
            }
            match token {
                None if end.is_none() => return Ok(out),
                Some(Token::Sign(c @ (')' | ']'))) if end == Some(*c) => return Ok(out),
                None | Some(Token::Sign(')' | ']')) => return Err("the brackets don't fit together".into()),
                Some(Token::Sign('+' | '-' | '*' | '/' | '%')) => return Err("a view can't calculate; put the result in the entry".into()),
                Some(Token::Compare(_)) => {
                    self.from = self.at[self.n].end;
                    self.n += 1;
                }
                Some(Token::Sign(c @ ('(' | '['))) => {
                    self.copy(&mut value);
                    let inner = self.level(Some(if *c == '(' { ')' } else { ']' }))?;
                    value.push_str(&inner);
                    self.copy(&mut value);
                }
                Some(Token::Number(n)) if n.parse::<i64>().ok().is_none_or(|v| v.to_string() != *n) => {
                    value.push_str(&self.src[self.from..self.at[self.n].start]);
                    _ = write!(value, "(\"{n}\"|{NUMBER})");
                    self.from = self.at[self.n].end;
                    self.n += 1;
                }
                Some(_) => self.copy(if ends { &mut out } else { &mut value }),
            }
        }
    }

    /// One token as it stands, with the space before it.
    fn copy(&mut self, to: &mut String) {
        let end = self.at[self.n].end;
        to.push_str(&self.src[self.from..end]);
        self.from = end;
        self.n += 1;
    }
}

fn check_tag(t: &[Token], views: &Views) -> std::result::Result<(), String> {
    let Some((Token::Word(name), rest)) = t.split_first() else { return Err("a tag has no name".into()) };
    if !TAGS.contains(name) {
        return Err(format!("the tag {name} isn't in the rules"));
    }
    match *name {
        "include" => match rest {
            [Token::Text(v)] if views.0.contains_key(*v) && is_view(v) => Ok(()),
            [Token::Text(v)] => Err(format!("there is no view {v:?}")),
            _ => Err("include needs the name of a view in quotes, and nothing else".into()),
        },
        "set" if !rest.contains(&Token::Sign('=')) => Err("set needs a value: {% set name = value %}".into()),
        "for" if rest.contains(&Token::Word("recursive")) => Err("recursive loops aren't in the rules; let a view include itself".into()),
        _ => check_expression(rest),
    }
}

fn check_expression(t: &[Token]) -> std::result::Result<(), String> {
    for (n, x) in t.iter().enumerate() {
        let before = |k: usize| n.checked_sub(k).map(|m| &t[m]);
        match x {
            Token::Sign('~') => return Err("~ isn't in the rules; put the values out one after the other".into()),
            Token::Sign('{') => return Err("an object can't be written in a view".into()),
            Token::Sign('|') => match t.get(n + 1) {
                Some(Token::Word(f)) if FILTERS.contains(f) => {}
                Some(Token::Word(f)) => return Err(format!("the filter {f} isn't in the rules")),
                _ => return Err("the name of a filter is expected after |".into()),
            },
            Token::Word("is") if before(1) != Some(&Token::Sign('.')) => {
                let test = match t.get(n + 1) {
                    Some(Token::Word("not")) => t.get(n + 2),
                    x => x,
                };
                match test {
                    Some(Token::Word(w)) if TESTS.contains(w) => {}
                    Some(Token::Word(w)) => return Err(format!("the test {w} isn't in the rules")),
                    _ => return Err("the name of a test is expected after is".into()),
                }
            }
            Token::Sign('(') => match before(1) {
                Some(Token::Word(f)) if before(2) == Some(&Token::Sign('|')) || (WORDS.contains(f) && before(2) != Some(&Token::Sign('.'))) => {}
                Some(Token::Word(f)) => return Err(format!("{f}(…) isn't in the rules: a view has no functions")),
                Some(Token::Sign(')' | ']') | Token::Text(_) | Token::Number(_)) => return Err("a view has no functions".into()),
                _ => {}
            },
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const DATA: &str = r#"{"t":"<b>T</b>","n":7,"neg":-3,"f":1.10,"half":0.5,"e":1e3,"big":12345678901234567890123,"yes":true,"no":false,"nil":null,"o":{"z":1,"a":"x"},"l":["a","<",3,true],"w":["run#v-2","a b"],"deep":{"d":{"d":{}}}}"#;

    fn one(src: &str) -> Result<String> {
        let views = Views([(ENTRY.to_owned(), src.to_owned()), ("part.html".to_owned(), "<{{ x }}>".to_owned())].into());
        Engine::new(&views, Limits::READER)?.html("a<b", DATA)
    }

    #[test]
    fn what_views_put_out() {
        for (src, want) in [
            ("{{ headword }}", "a&lt;b"),
            ("{{ entry.t }}|{{ entry.t|markup }}|{{ '<i>' }}", "&lt;b&gt;T&lt;/b&gt;|<b>T</b>|&lt;i&gt;"),
            ("{{ [entry.t|markup]|first }}{{ entry.t|markup|default('') }}", "<b>T</b><b>T</b>"),
            ("{{ entry.n }} {{ entry.neg }} {{ entry.f }} {{ entry.half }} {{ entry.e }} {{ entry.big }} {{ entry.yes }} {{ entry.no }}", "7 -3 1.10 0.5 1e3 12345678901234567890123 true false"),
            ("{{ entry.l|join(', ') }} {{ entry.l|length }} {{ entry.l|first }} {{ entry.l|last }} {{ entry.w|join }}", "a, &lt;, 3, true 4 a true run#v-2a b"),
            ("{% for k, v in entry.o|items %}{{ loop.index }}{{ k }}={{ v }}{% if not loop.last %};{% endif %}{% endfor %}", "1z=1;2a=x"),
            ("{% for w in entry.w %}{{ w|entry_link }} {{ w|res }} {% else %}none{% endfor %}{% for x in entry.none %}{% else %}none{% endfor %}", "entry://run#v-2 res://run%23v-2 entry://a%20b res://a%20b none"),
            ("{% if entry.a.b.c %}y{% elif entry.nil %}n{% else %}{{ entry.a.b|default('d') }}{% endif %}", "d"),
            ("{% if entry.t is string and entry.l is sequence and entry.o is mapping and entry.x is not defined %}y{% endif %}", "y"),
            ("{% if (entry.n) == 7 and not (entry.half > 1) and 'a' in entry.l %}y{% endif %}", "y"),
            ("{% set x = entry.n %}{% include 'part.html' %}{% with x = 1 %}{%- include \"part.html\" -%}{% endwith %} {{ x }}", "<7><1> 7"),
            ("{# {% block %} {{ x|safe }} #}a { b } {{ '{% raw %}' }}", "a { b } {% raw %}"),
            ("{{ entry['t'] }}{{ entry.l[0] }}{{ entry.l[1:3]|length }}{{ 'x' if entry.no else 'y' }}", "&lt;b&gt;T&lt;/b&gt;a2y"),
        ] {
            assert_eq!(one(src).as_deref(), Ok(want), "{src}");
        }
    }

    #[test]
    fn markup_comes_out_as_it_is_written() {
        let own = "<handwriting data-word=\"字\" Data-X='a&b>c'>\n  <canvas id=strokeCanvas></canvas><X-y/ hidden></x-Y>\n</handwriting><br/> & <!-- c --><script>if(a<b)x(\"'\")</script>";
        let body = format!("{{\"m\":{0},\"l\":[{0}]}}", serde_like(own));
        assert_eq!(render("{{ entry.m|markup }}|{% for x in entry.l %}{{ x|markup }}{% endfor %}", &body), Ok(format!("{own}|{own}")));
        // The same string without the filter is text, also in an attribute and in a script.
        let mut text = String::new();
        crate::escape(own, &mut text);
        assert!(text.starts_with("&lt;handwriting data-word=&quot;字&quot;") && !text.contains('<') && !text.contains('"'));
        assert_eq!(render("{{ entry.m }}<i title=\"{{ entry.m }}\"><script>\"{{ entry.m }}\"</script>", &body), Ok(format!("{text}<i title=\"{text}\"><script>\"{text}\"</script>")));
    }

    fn serde_like(s: &str) -> String {
        format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n"))
    }

    #[test]
    fn json_for_scripts() {
        let data = r#"{"s":"it's \"</script><!--\" & \\ \u2028\n\u0001字","n":1.10,"e":1e3,"i":7,"l":[true,null,-0,[],{}],"o":{"z<":1,"a":"x"},"m":"<b>x</b>"}"#;
        for (src, want) in [
            ("{{ entry.s|tojson }}", r#""it\u0027s \"\u003c/script\u003e\u003c!--\" \u0026 \\ \u2028\n\u0001字""#),
            ("<script>f({{ entry.n|tojson }}, {{ entry.e|tojson }}, {{ entry.i }}, {{ headword|tojson }})</script>", "<script>f(1.10, 1e3, 7, \"h\")</script>"),
            ("{{ entry.l|tojson }} {{ entry.o|tojson }}", r#"[true,null,-0,[],{}] {"z\u003c":1,"a":"x"}"#),
            ("<i data-x='{{ entry.o|tojson }}'>", r#"<i data-x='{"z\u003c":1,"a":"x"}'>"#),
            ("{{ entry.none|default([])|tojson }}{{ (entry.n < 2)|tojson }}{{ [1.50, 'a']|tojson }}", "[]true[1.50,\"a\"]"),
        ] {
            assert_eq!(render(src, data).as_deref(), Ok(want), "{src}");
        }
        for (src, why) in [("{{ entry.none|tojson }}", "doesn't exist"), ("{{ entry.m|markup|tojson }}", "HTML can't")] {
            let e = render(src, data).unwrap_err().to_string();
            assert!(e.contains(why), "{src}: {e}");
        }
        let long = format!("{{\"s\":\"{}\"}}", "<".repeat(1 << 20));
        assert!(render("{{ [entry.s,entry.s]|tojson }}", &long).unwrap_err().to_string().contains("too long") || render("{{ entry.s|tojson }}", &long).is_err());
    }

    fn render(src: &str, data: &str) -> Result<String> {
        Engine::new(&Views([(ENTRY.to_owned(), src.to_owned())].into()), Limits::BUILD)?.html("h", data)
    }

    /// Every comparison of two numbers, as two fields, with one in the view, and in a list.
    #[test]
    fn numbers_are_compared_by_their_exact_value() {
        // In order; those in one row are equal.
        let rows: [&[&str]; 14] = [
            &["-20", "-2e1"], &["-10.50", "-10.5"], &["-9.5"], &["-1.50", "-15e-1"], &["0", "-0", "0.00", "0e9"], &["0.1", "1e-1"], &["0.10000000000000000001"], &["1.10", "1.1", "11E-1"],
            &["2", "2.0", "2e0"], &["9.50"], &["10", "1e1", "10.0"], &["100", "1.0E+2"], &["1e3", "1000", "1000.0"], &["12345678901234567890123", "12345678901234567890123.0"],
        ];
        for (i, x) in rows.iter().enumerate() {
            for (j, y) in rows.iter().enumerate() {
                for (a, b) in x.iter().flat_map(|a| y.iter().map(move |b| (a, b))) {
                    let data = format!("{{\"a\":{a},\"b\":{b},\"l\":[\"{b}\",{b}]}}");
                    let want = [i == j, i != j, i < j, i <= j, i > j, i >= j].map(|x| x.to_string()).join(" ") + if i == j { " true false" } else { " false true" };
                    for r in ["entry.b", b] {
                        let src = ["==", "!=", "<", "<=", ">", ">="].map(|op| format!("{{{{ entry.a {op} {r} }}}}")).join(" ") + " {{ entry.a in entry.l }} {{ entry.a not in entry.l }}";
                        assert_eq!(render(&src, &data).as_ref(), Ok(&want), "{a} {b}: {src}");
                    }
                    // They come out with the characters they have in the entry.
                    assert_eq!(render("{{ entry.a }} {{ [entry.b]|join }}", &data), Ok(format!("{a} {b}")));
                }
            }
        }
    }

    #[test]
    fn numbers_are_no_texts() {
        let data = r#"{"i":10,"d":1.10,"e":1e3,"z":0.00,"si":"10","sd":"1.10","t":"1.10 m","l":[1,"1.10",[2]],"o":{"1.10":1},"yes":true,"nil":null}"#;
        for (src, want) in [
            ("{{ entry.i == entry.si }}{{ entry.d == entry.sd }}{{ entry.d in entry.l }}{{ entry.d != entry.sd }}", "falsefalsefalsetrue"),
            ("{{ entry.d is string }}{{ entry.d is mapping }}{{ entry.d is defined }}", "falsefalsetrue"),
            // Texts are compared as texts, whatever is in them.
            ("{{ entry.si < '9' }}{{ entry.sd == '1.1' }}", "truefalse"),
            // Only zero is false, however it is written.
            ("{% if entry.z %}y{% else %}n{% endif %}{% if entry.d and entry.e %}y{% endif %}{% if 0.0 %}y{% endif %}", "ny"),
            ("{{ entry.i == entry.yes }}{{ entry.none == 'x' }}{{ entry.none == 0 }}{{ entry.nil == 0 }}{{ entry.yes == true }}", "falsefalsefalsefalsetrue"),
            ("{{ 1.10 }} {{ -1e3 }} {{ [2.50, -0]|join(' ') }} {{ entry.none|default(0.50) }}", "1.10 -1e3 2.50 -0 0.50"),
        ] {
            assert_eq!(render(src, data).as_deref(), Ok(want), "{src}");
        }
        for (src, why) in [
            ("{{ entry.i < entry.si }}", "a number and a text have no order"), ("{{ '2' > entry.d }}", "a text and a number have no order"), ("{{ entry.d <= entry.none }}", "doesn't exist"),
            ("{{ entry.nil < 1 }}", "null and a number"), ("{{ entry.yes > 0 }}", "true or false and a number"), ("{{ entry.l < 1 }}", "a list and a number"),
            ("{{ entry.d in entry.t }}", "a number can't be looked for in a text"), ("{{ entry.d in entry.o }}", "in an object"), ("{{ 1 in entry.i }}", "in a number"),
            ("{{ entry.l == entry.l }}", "a list can't be compared"), ("{{ entry.o == entry.o }}", "an object can't be compared"), ("a\n{{ entry.i < 'x' }}", "entry.html:2"),
        ] {
            let e = render(src, data).unwrap_err().to_string();
            assert!(e.contains(why), "{src}: {e}");
        }
        assert!(render("{{ entry.a < 1 }}", r#"{"a":1e99999999999999999999}"#).unwrap_err().to_string().contains("exponent"));
    }

    /// The comparisons keep the place that Jinja gives them among the other operators.
    #[test]
    fn comparisons_in_larger_expressions() {
        for (src, want) in [
            ("{{ not entry.a > 2 }}{{ not entry.a not in [1, 2] }}", "truefalse"),
            ("{{ entry.a < 2 and entry.b > 2 or false }}{{ 1 == 2 or entry.a == 1.5 }}", "truetrue"),
            ("{{ 'y' if entry.a < entry.b else 'n' }}{{ (entry.a < 1) == false }}", "ytrue"),
            ("{{ entry.l|length > 2 }}{{ 3 == entry.l|length }}{{ entry.l[0] < entry.l[2] }}{{ [entry.a < 1, entry.a < 2]|join(',') }}", "truetruetruefalse,true"),
            ("{% for x in entry.l if x > 1.5 and x != 30 %}{{ x }}{% if loop.index < 2 %},{% endif %}{% endfor %}", "20.0,"),
            ("{% for k, v in entry.o|items %}{% if v >= 1e1 %}{{ k }}{% endif %}{% endfor %}{% if 'in' in entry.o and entry.o.in == 7 %}!{% endif %}", "x!"),
            ("{%- set big = entry.b >= 10 -%} {{- big -}} {%- with y = entry.b == 10, z = 1 -%} {{ y }}{{ z }}{% endwith %}", "truetrue1"),
            ("{% if entry.none is not defined and entry.a is defined %}y{% elif entry.a<2 %}z{% endif %}{{ entry.x|default(entry.a<2) }}", "ytrue"),
            ("{{ entry.l[-1] }}{{ entry.l[:-1]|length }}{{ entry.l[1:]|first }}{{ entry.l.0 }} a < b { c }", "30220.01.5 a < b { c }"),
        ] {
            assert_eq!(render(src, r#"{"a":1.50,"b":1e1,"l":[1.5,20.0,30],"o":{"x":10,"in":7}}"#).as_deref(), Ok(want), "{src}");
        }
    }

    #[test]
    fn what_fails_with_an_entry() {
        for (src, why) in [
            ("{{ entry.x }}", "doesn't exist"), ("{{ entry.x.y.z }}", "doesn't exist"), ("{{ entry.nil }}", "null"), ("{{ entry.o }}", "map can't"), ("{{ entry.l }}", "sequence can't"),
            ("a\n{{ entry.x }}", "entry.html:2"), ("{{ entry.x|join }}{{ entry.x|entry_link }}", "doesn't exist"), ("{{ [entry.o]|join }}", "map can't"),
        ] {
            let e = one(src).unwrap_err().to_string();
            assert!(e.contains(why), "{src}: {e}");
        }
        let views = |s: &str| Views([(ENTRY.to_owned(), s.to_owned())].into());
        let bad_html = Engine::new(&views("{{ entry.t|markup }}"), Limits::READER).unwrap().html("a", r#"{"t":"<script>x"}"#);
        assert!(bad_html.unwrap_err().to_string().contains("<script> isn't closed"));
    }

    #[test]
    fn what_a_view_may_not_have() {
        for src in [
            "{% autoescape false %}{{ entry.t }}{% endautoescape %}", "{%- extends 'part.html' %}", "{% block a %}{% endblock %}", "{% import 'part.html' as a %}", "{% from 'part.html' import a %}",
            "{% macro a() %}{% endmacro %}", "{% call a() %}{% endcall %}", "{% filter upper %}a{% endfilter %}", "{% raw %}a{% endraw %}", "{% do x %}",
            "{% include entry.t %}", "{% include 'none.html' %}", "{% include 'part.html' ignore missing %}", "{% include ['part.html'] %}", "{% include '../entry.html' %}",
            "{% set x %}a{% endset %}", "{% for x in entry.l recursive %}{% endfor %}", "{% for x in entry.l %}{{ loop(x) }}{% endfor %}", "{% for x in entry.l %}{{ loop.cycle('a','b') }}{% endfor %}",
            "{{ entry.t|safe }}", "{{ entry.t|upper }}", "{{ range(3) }}", "{{ entry.t.upper() }}", "{{ debug() }}", "{{ (entry.t)(1) }}", "{{ entry.l[0](1) }}", "{{ 1(2) }}",
            "{{ entry.n + 1 }}", "{{ entry.n - 1 }}", "{{ entry.n -1 }}", "{{ -entry.n }}", "{{ entry.n * 2 }}", "{{ entry.n / 2 }}", "{{ entry.n // 2 }}", "{{ entry.n % 2 }}", "{{ entry.n ** 2 }}", "{{ 1 - 1 }}", "{{ 'a' + 'b' }}",
            "{{ 1 < entry.n < 9 }}", "{{ entry.n < }}", "{{ < 1 }}", "{{ entry.n = 1 }}", "{{ entry.n < = 1 }}", "{{ (entry.n < 1 }}", "{{ entry.n < 1) }}", "{{ entry.l[1) }}", "{{ 0x10 }}", "{{ 1_000 }}", "{{ 010 }}", "{{ 1.x }}",
            "{{ entry.n|__lt(1) }}", "{{ '1'|__number }}",
            "{{ entry.n is odd }}", "{{ entry.n is not even }}", "{{ 'a' ~ entry.t }}", "{{ {'a': 1}.a }}", "{{ '{#' }}{% autoescape false %}{{ '#}' }}",
            "{{ entry.t", "{% if entry.t", "{# a", "{% if entry.t %}", "{{ 'a }}", "{% %}", "{{ entry. }}", "{% if self.x() %}{% endif %}", "{{ super() }}",
        ] {
            let e = one(src);
            assert!(e.is_err(), "{src} → {e:?}");
        }
        assert!(Engine::new(&Views::default(), Limits::READER).is_err());
        // Parts that are no views may hold anything, and can't be included.
        let with_other = |src: &str| Views([(ENTRY.to_owned(), src.to_owned()), ("later.bin".to_owned(), "{% x".to_owned()), (SCHEMA.to_owned(), "{{".to_owned())].into());
        assert!(Engine::new(&with_other("a"), Limits::READER).is_ok());
        for name in ["later.bin", SCHEMA] {
            assert!(Engine::new(&with_other(&format!("{{% include '{name}' %}}")), Limits::READER).is_err());
        }
        let e = one("a\nb {{ x|safe }}").unwrap_err().to_string();
        assert_eq!(e, "entry.html: line 2: the filter safe isn't in the rules");
    }

    #[test]
    fn limits() {
        let views = |s: &str| Views([(ENTRY.to_owned(), s.to_owned())].into());
        let run = |s: &str, l: Limits, data: &str| Engine::new(&views(s), l).unwrap().html("a", data).map(|h| h.len()).map_err(|e| e.to_string());
        // A view that includes itself for ever.
        let e = run("{% include 'entry.html' %}", Limits::READER, "{}").unwrap_err();
        assert!(e.contains("recursion"), "{e}");
        // Loops in loops.
        let many = format!("{{\"l\":[{}]}}", vec!["1"; 1000].join(","));
        let e = run("{% for a in entry.l %}{% for b in entry.l %}{% for c in entry.l %}{% endfor %}{% endfor %}{% endfor %}", Limits::READER, &many).unwrap_err();
        assert!(e.contains("fuel"), "{e}");
        // Comparisons cost what they read.
        let numbers = format!("{{\"l\":[{}],\"t\":\"{}\"}}", vec!["1.50"; 1000].join(","), "x".repeat(100_000));
        for s in ["{% for a in entry.l %}{% for b in entry.l %}{{ 2.5 in entry.l }}{% endfor %}{% endfor %}", "{% for a in entry.l %}{% for b in entry.l %}{% if entry.t == entry.t and 'y' in entry.t %}{% endif %}{% endfor %}{% endfor %}"] {
            let e = run(s, Limits::READER, &numbers).unwrap_err();
            assert!(e.contains("fuel"), "{e}");
        }
        // More HTML than allowed, by loops and by join.
        let long = format!("{{\"l\":[{}],\"t\":\"{}\"}}", vec!["1"; 1000].join(","), "x".repeat(100_000));
        for s in ["{% for a in entry.l %}{{ entry.t }}{% endfor %}", "{{ entry.l|join(entry.t) }}"] {
            let e = run(s, Limits::READER, &long).unwrap_err();
            assert!(e.contains("over 16 MB") || e.contains("too long"), "{e}");
        }
        // What a build accepts, a reader does too.
        let nested = |n: usize| format!("{}{}", "{\"d\":".repeat(n), "{}") + &"}".repeat(n);
        let deep = "{% if e is not defined %}{% set e = entry %}{% endif %}<i>{% if e.d %}{% with e = e.d %}{% include 'entry.html' %}{% endwith %}{% endif %}</i>";
        let most = |l: Limits| (1..120).take_while(|&n| run(deep, l, &nested(n)).is_ok()).last().unwrap();
        let (build, reader) = (most(Limits::BUILD), most(Limits::READER));
        assert!(build >= 20 && reader > build, "{build} {reader}");
    }

    #[test]
    fn many_threads_give_the_same() {
        let views = Views([(ENTRY.to_owned(), "{{ headword }}{% for x in entry.l %}<i>{{ x }}</i>{% endfor %}".to_owned())].into());
        let engine = Engine::new(&views, Limits::READER).unwrap();
        let one = engine.html("a", DATA).unwrap();
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| (0..500).for_each(|_| assert_eq!(engine.html("a", DATA).unwrap(), one)));
            }
        });
    }
}
