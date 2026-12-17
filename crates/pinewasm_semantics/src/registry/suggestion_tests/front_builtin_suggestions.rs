//! `suggest` on misspellings of the real built-in names, against measuring
//! every candidate with [`reference_distance`]. Restored unchanged: its
//! oracle is that brute-force definition, not a copy of removed code.

use super::reference_distance;
use crate::registry::BuiltinRegistry;

/// The closest candidate by definition: every candidate measured, the
/// nearest within two edits kept, ties going to the first in name order.
fn reference_closest<'a>(name: &str, candidates: &[&'a str]) -> Option<&'a str> {
    candidates
        .iter()
        .map(|candidate| (reference_distance(name, candidate), *candidate))
        .filter(|(distance, _)| *distance <= 2)
        .min()
        .map(|(_, candidate)| candidate)
}

/// How many candidates are exactly as near to `name` as the nearest one
/// that could be suggested (zero when none can).
fn nearest_count(name: &str, candidates: &[&str]) -> usize {
    let distances: Vec<usize> = candidates
        .iter()
        .map(|candidate| reference_distance(name, candidate))
        .filter(|distance| *distance <= 2)
        .collect();
    let nearest = distances.iter().min().copied();
    distances
        .iter()
        .filter(|distance| Some(**distance) == nearest)
        .count()
}

#[test]
fn suggestions_for_built_in_names_match_the_definition() {
    let registry = BuiltinRegistry::standard_ref();
    let mut names: Vec<&'static str> = registry
        .series
        .keys()
        .chain(registry.functions.keys())
        .chain(registry.constants.keys())
        .copied()
        .collect();
    assert_eq!(names.len(), registry.suggestion_candidates());
    names.sort_unstable();
    // A spread of the built-in names, and the longest ones: those are
    // past the 32 characters a suggestion compares.
    let mut sample: Vec<&str> = names.iter().copied().step_by(37).collect();
    let mut by_length = names.clone();
    by_length.sort_by_key(|name| std::cmp::Reverse(name.chars().count()));
    sample.extend(&by_length[..8]);
    assert!(by_length[0].chars().count() > 32, "{}", by_length[0]);

    // Misspell each five ways and compare the answer with measuring
    // every candidate.
    let (mut compared, mut ties) = (0, 0);
    for name in sample {
        let chars: Vec<char> = name.chars().collect();
        let middle = chars.len() / 2;
        let mut dropped = chars.clone();
        dropped.remove(middle);
        let mut replaced = chars.clone();
        replaced[middle] = '_';
        let mut doubled = chars.clone();
        doubled.insert(middle, chars[middle]);
        let far: String = chars.iter().rev().collect::<String>() + "zzz";
        for misspelled in [
            dropped.iter().collect::<String>(),
            replaced.iter().collect::<String>(),
            doubled.iter().collect::<String>(),
            format!("{name}xy"),
            far,
        ] {
            assert_eq!(
                registry.suggest(&misspelled),
                reference_closest(&misspelled, &names),
                "{misspelled:?} (from {name:?})"
            );
            compared += 1;
            if nearest_count(&misspelled, &names) > 1 {
                ties += 1;
            }
        }
    }
    assert!(compared >= 100, "{compared}");
    // Some of those answers were a choice between equally near names.
    assert!(ties > 0);
}
