//! Levenshtein automata (transpositions count as one edit) intersected with an FST.

use std::sync::OnceLock;

use levenshtein_automata::{Distance, LevenshteinAutomatonBuilder, DFA, SINK_STATE};

static BUILDERS: OnceLock<[LevenshteinAutomatonBuilder; 2]> = OnceLock::new();

/// Recommended reader policy: no fuzzing under 3 characters, distance 1 for
/// 3–5 characters, distance 2 from 6.
pub fn policy_distance(query: &str) -> u8 {
    match query.chars().count() {
        0..=2 => 0,
        3..=5 => 1,
        _ => 2,
    }
}

pub fn build_dfa(query: &str, distance: u8) -> DFA {
    let b = BUILDERS.get_or_init(|| {
        [LevenshteinAutomatonBuilder::new(1, true), LevenshteinAutomatonBuilder::new(2, true)]
    });
    b[(distance.clamp(1, 2) - 1) as usize].build_dfa(query)
}

pub fn distance_of(dfa: &DFA, text: &[u8]) -> Option<u8> {
    let mut s = dfa.initial_state();
    for &b in text {
        s = dfa.transition(s, b);
        if s == SINK_STATE {
            return None;
        }
    }
    match dfa.distance(s) {
        Distance::Exact(d) => Some(d),
        Distance::AtLeast(_) => None,
    }
}

pub struct DfaAutomaton<'a>(pub &'a DFA);

impl fst::Automaton for DfaAutomaton<'_> {
    type State = u32;

    fn start(&self) -> u32 {
        self.0.initial_state()
    }

    fn is_match(&self, s: &u32) -> bool {
        matches!(self.0.distance(*s), Distance::Exact(_))
    }

    fn can_match(&self, s: &u32) -> bool {
        *s != SINK_STATE
    }

    fn accept(&self, s: &u32, b: u8) -> u32 {
        self.0.transition(*s, b)
    }
}
