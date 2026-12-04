//! Typing sessions for the benchmark. A session is the sequence of strings a
//! search box holds as someone types, one per keystroke.

use std::collections::HashMap;
use std::path::Path;

use anyhow::Result;
use odix_core::text::{html_to_text, is_cjk, tokens};
use odix_core::{Odix, NormProfile};
use rand::distributions::WeightedIndex;
use rand::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Session {
    pub kind: String,
    /// The word the person meant to type.
    pub target: String,
    pub keystrokes: Vec<String>,
}

#[derive(Serialize, Deserialize, Debug)]
pub struct QuerySet {
    pub note: String,
    pub sessions: Vec<Session>,
}

pub struct Counts {
    pub en: usize,
    pub zh: usize,
    pub accented: usize,
    pub fullwidth: usize,
    pub typo: usize,
    pub backspace: usize,
}

fn prefixes(chars: &[char], max: usize) -> Vec<String> {
    (1..=chars.len().min(max)).map(|n| chars[..n].iter().collect()).collect()
}

fn capitalize(w: &str) -> String {
    let mut c = w.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// English word frequencies from the text of every entry of `odix`.
fn english_frequencies(odix: &Odix) -> Vec<(String, u32)> {
    let norm = NormProfile::default();
    let mut counts: HashMap<String, u32> = HashMap::new();
    let mut text = String::new();
    for id in 0..odix.entry_count() {
        let Ok(html) = odix.entry_html(id) else { continue };
        text.clear();
        html_to_text(&html, &mut text);
        for t in tokens(&text, &norm) {
            let n = t.chars().count();
            if (3..=14).contains(&n) && t.bytes().all(|b| b.is_ascii_lowercase()) {
                *counts.entry(t).or_default() += 1;
            }
        }
    }
    let mut v: Vec<(String, u32)> = counts.into_iter().filter(|(_, c)| *c >= 3).collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    v
}

pub fn generate(english: &Path, chinese: &Path, c: &Counts, seed: u64) -> Result<QuerySet> {
    let mut rng = StdRng::seed_from_u64(seed);
    let en = Odix::open(english)?;
    let freq = english_frequencies(&en);
    // People rarely look up the most common words; skip the top 150 (the, of, and…).
    let pool: Vec<&(String, u32)> = freq.iter().skip(150).collect();
    let weights = WeightedIndex::new(pool.iter().map(|(_, n)| *n as f64))?;
    let pick_en = |rng: &mut StdRng| pool[weights.sample(rng)].0.clone();

    let mut sessions = Vec::new();
    for i in 0..c.en {
        let w = pick_en(&mut rng);
        // Phone keyboards capitalize the first letter of a field about as often as not.
        let typed = if i % 3 == 0 { capitalize(&w) } else { w.clone() };
        let cs: Vec<char> = typed.chars().collect();
        sessions.push(Session { kind: "english".into(), target: w, keystrokes: prefixes(&cs, 12) });
    }

    // Chinese: an IME commits one character (or word) at a time.
    let zh = Odix::open(chinese)?;
    let mut zh_words = Vec::new();
    for id in 0..zh.entry_count() {
        if let Ok(h) = zh.headword(id) {
            let n = h.chars().count();
            if (2..=4).contains(&n) && h.chars().all(is_cjk) {
                zh_words.push(h);
            }
        }
    }
    for _ in 0..c.zh {
        if let Some(w) = zh_words.choose(&mut rng) {
            let cs: Vec<char> = w.chars().collect();
            sessions.push(Session { kind: "chinese".into(), target: w.clone(), keystrokes: prefixes(&cs, 12) });
        }
    }

    // Accented Latin headwords, typed with their accents (the non-ASCII normalization path).
    let mut accented = Vec::new();
    for id in 0..en.entry_count() {
        if let Ok(h) = en.headword(id) {
            if !h.is_ascii() && h.chars().all(|ch| ch.is_alphabetic() || ch == ' ' || ch == '-') && h.chars().any(|ch| ch.is_ascii_alphabetic()) && h.chars().count() >= 4 {
                accented.push(h);
            }
        }
    }
    accented.sort();
    accented.dedup();
    for _ in 0..c.accented {
        if let Some(w) = accented.choose(&mut rng) {
            let cs: Vec<char> = w.chars().collect();
            sessions.push(Session { kind: "accented".into(), target: w.clone(), keystrokes: prefixes(&cs, 12) });
        }
    }

    // Full-width Latin letters, as some CJK keyboards produce (NFKC folds them).
    for _ in 0..c.fullwidth {
        let w = pick_en(&mut rng);
        let fw: Vec<char> = w.chars().map(|ch| char::from_u32(ch as u32 - 'a' as u32 + 0xFF41).unwrap_or(ch)).collect();
        sessions.push(Session { kind: "fullwidth".into(), target: w, keystrokes: prefixes(&fw, 12) });
    }

    // A wrong letter partway through, then two more letters: the tail misses.
    let letters: Vec<char> = ('a'..='z').collect();
    for _ in 0..c.typo {
        let w = pick_en(&mut rng);
        let cs: Vec<char> = w.chars().collect();
        let at = rng.gen_range(1..cs.len() - 1);
        let mut typed: Vec<char> = cs[..at].to_vec();
        let wrong = **letters.iter().filter(|&&l| l != cs[at]).collect::<Vec<_>>().choose(&mut rng).unwrap();
        typed.push(wrong);
        typed.extend(cs[at + 1..].iter().take(2));
        sessions.push(Session { kind: "typo".into(), target: w, keystrokes: prefixes(&typed, 14) });
    }

    // A wrong letter, deleted with backspace, then the rest of the word.
    for _ in 0..c.backspace {
        let w = pick_en(&mut rng);
        let cs: Vec<char> = w.chars().collect();
        let at = rng.gen_range(1..cs.len() - 1);
        let mut keys = prefixes(&cs[..at], 12);
        let wrong = **letters.iter().filter(|&&l| l != cs[at]).collect::<Vec<_>>().choose(&mut rng).unwrap();
        let mut bad: String = cs[..at].iter().collect();
        bad.push(wrong);
        keys.push(bad);
        keys.extend(prefixes(&cs, 12).into_iter().skip(at - 1));
        sessions.push(Session { kind: "backspace".into(), target: w, keystrokes: keys });
    }

    let n: usize = sessions.iter().map(|s| s.keystrokes.len()).sum();
    Ok(QuerySet {
        note: format!(
            "seed {seed}; English words weighted by their frequency in the text of {} (top 150 skipped), \
             one in three capitalized; Chinese: uniform over 2–4 character headwords of {}; {} accented headwords available; \
             {} sessions, {n} keystrokes",
            english.file_name().unwrap_or_default().to_string_lossy(),
            chinese.file_name().unwrap_or_default().to_string_lossy(),
            accented.len(),
            sessions.len()
        ),
        sessions,
    })
}
