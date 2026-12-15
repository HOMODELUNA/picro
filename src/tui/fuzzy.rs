//! Fuzzy (subsequence) matching for slash-command completion.
//!
//! The scoring mirrors `@earendil-works/pi-tui`'s `dist/fuzzy.js`, so a query
//! scores a name the same way in both implementations: consecutive matches are
//! rewarded, gaps and later positions are penalized, word boundaries are
//! rewarded, and an exact match wins outright. Comparisons are
//! case-insensitive.
//!
//! Scores are integral here instead of floating point; every pi term is scaled
//! by ten (`-5` → `-50`, `+0.1 * i` → `+i`) so the ordering and the tie sets are
//! identical. Lower is better.
//!
//! Two deliberate differences from pi, both because slash-command completion
//! only ever ranks a single token:
//!
//! - pi splits the query on whitespace and `/` and requires every token to
//!   match; [`score`] matches the whole query as one subsequence.
//! - pi retries the query with letters and digits swapped (its `gpt4`/`4gpt`
//!   model-name fallback); [`score`] has no such fallback.
//!
//! Ordering also differs by design: pi ranks every command with
//! `fuzzyFilter`, while picro keeps prefix hits in front of fuzzy hits (see
//! `super::commands::command_candidates_with`). Only the scoring is shared.

/// Characters that end a word for the boundary bonus.
///
/// This is the ASCII subset of pi's `/[\s\-_./:]/`; command names are ASCII, so
/// the exotic whitespace pi's `\s` also accepts never appears here.
const WORD_SEPARATORS: &[char] = &[' ', '\t', '\n', '\r', '-', '_', '.', '/', ':'];

/// Score `query` against `text`; `None` when `query` is not a subsequence.
///
/// Every character of `query` must appear in `text` in order, but not
/// necessarily next to each other. An empty query matches everything with `0`.
pub fn score(query: &str, text: &str) -> Option<i32> {
    let query = query.to_lowercase();
    let text = text.to_lowercase();
    if query.is_empty() {
        return Some(0);
    }
    let query: Vec<char> = query.chars().collect();
    let text: Vec<char> = text.chars().collect();
    if query.len() > text.len() {
        return None;
    }

    let mut matched = 0;
    let mut score = 0;
    let mut last_match: Option<usize> = None;
    let mut consecutive = 0;
    for (index, character) in text.iter().enumerate() {
        if matched == query.len() {
            break;
        }
        if *character != query[matched] {
            continue;
        }
        match last_match {
            // Reward runs of consecutive hits.
            Some(previous) if previous + 1 == index => {
                consecutive += 1;
                score -= consecutive * 50;
            }
            Some(previous) => {
                consecutive = 0;
                // Penalize the characters skipped between two hits.
                score += (index - previous - 1) as i32 * 20;
            }
            None => consecutive = 0,
        }
        // Reward hits at the start of a word (`i == 0` or after a separator).
        let boundary = index == 0 || WORD_SEPARATORS.contains(&text[index - 1]);
        if boundary {
            score -= 100;
        }
        // Slight penalty for later hits.
        score += index as i32;
        last_match = Some(index);
        matched += 1;
    }

    if matched < query.len() {
        return None;
    }
    if query.len() == text.len() && query.iter().eq(text.iter()) {
        score -= 1000;
    }
    Some(score)
}

/// Indices of the `names` that `query` matches, best first.
///
/// Ties break on the lowercased name, so the result does not depend on the
/// caller's input order. A blank query matches everything in input order,
/// matching pi's "empty query filters nothing" behavior.
pub fn rank(query: &str, names: &[&str]) -> Vec<usize> {
    if query.trim().is_empty() {
        return (0..names.len()).collect();
    }
    let mut scored: Vec<(i32, String, usize)> = names
        .iter()
        .enumerate()
        .filter_map(|(index, name)| {
            score(query, name).map(|score| (score, name.to_lowercase(), index))
        })
        .collect();
    scored.sort_by(|left, right| left.0.cmp(&right.0).then_with(|| left.1.cmp(&right.1)));
    scored.into_iter().map(|(_, _, index)| index).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SKILL: &str = "skill:simplified-technical-chinese";

    #[test]
    fn queries_match_as_a_subsequence_without_being_contiguous() {
        assert!(score("sim", SKILL).is_some());
        assert!(score("stc", SKILL).is_some());
        assert!(score("sKILL:stc", SKILL).is_some());
        // Order matters, and every query character must be present.
        assert!(score("tim", SKILL).is_none());
        assert!(score("smk", SKILL).is_none());
        assert!(score("zz", SKILL).is_none());
        assert!(score("simplified-technical-chinese-x", SKILL).is_none());
    }

    #[test]
    fn consecutive_hits_outrank_scattered_hits() {
        let consecutive = score("abc", "abc-prompt").unwrap();
        let scattered = score("abc", "axbxc-prompt").unwrap();
        assert!(consecutive < scattered, "{consecutive} vs {scattered}");
        assert_eq!(rank("abc", &["axbxc-prompt", "abc-prompt"]), [1, 0]);
    }

    #[test]
    fn a_separator_starts_a_new_word_for_the_boundary_bonus() {
        // The colon in `skill:<name>` makes the name start on a word boundary,
        // so the same name scores better after the prefix than without it.
        let after_colon = score("code", "skill:code-review").unwrap();
        let mid_word = score("code", "skillcode-review").unwrap();
        assert!(after_colon < mid_word, "{after_colon} vs {mid_word}");
        // The hyphen inside the name is a boundary too.
        assert!(
            score("technical", SKILL).unwrap() < score("technical", "simplifiedtechnical").unwrap()
        );
    }

    #[test]
    fn an_exact_match_scores_lowest() {
        let exact = score("model", "model").unwrap();
        let longer = score("model", "models").unwrap();
        assert!(exact < longer, "{exact} vs {longer}");
        assert_eq!(score("model", "model"), Some(-1590));
        assert_eq!(rank("model", &["models", "model"]), [1, 0]);
    }

    #[test]
    fn scores_follow_the_pi_tui_formula() {
        // consecutive: -100 (boundary) - 50 + 1 (position) = -149, plus the
        // -1000 exact-match term.
        assert_eq!(score("ab", "ab"), Some(-1149));
        // gapped: -100 (boundary, position 0) + 20 (one skipped char)
        //         - 100 (boundary after `-`) + 2 (position) = -178.
        assert_eq!(score("ab", "a-b"), Some(-178));
    }

    #[test]
    fn matching_ignores_case() {
        assert_eq!(score("MODEL", "model"), score("model", "model"));
        assert_eq!(score("model", "MODEL"), score("model", "model"));
        assert_eq!(score("SKILL:Sim", SKILL), score("skill:sim", SKILL));
        assert_eq!(
            rank("SIM", &["model", SKILL]),
            rank("sim", &["model", SKILL])
        );
    }

    #[test]
    fn an_empty_query_matches_everything_in_input_order() {
        assert_eq!(score("", SKILL), Some(0));
        assert_eq!(rank("", &["b", "a", "c"]), [0, 1, 2]);
        // A blank query filters nothing, like pi's `fuzzyFilter`.
        assert_eq!(rank("   ", &["b", "a"]), [0, 1]);
    }

    #[test]
    fn unmatched_queries_return_nothing() {
        assert_eq!(score("zz", "model"), None);
        assert!(rank("zz", &["model", "help"]).is_empty());
    }

    #[test]
    fn rank_orders_by_score_then_lowercased_name() {
        // The better score wins regardless of input order.
        assert_eq!(rank("mod", &["mo-del", "models"]), [1, 0]);
        // Equal scores break on the name, whatever the input order is.
        assert_eq!(rank("sim", &["sim-x", "sim-y"]), [0, 1]);
        assert_eq!(rank("sim", &["sim-y", "sim-x"]), [1, 0]);
        assert_eq!(rank("sim", &["Skill:sim-Y", "skill:sim-x"]), [1, 0]);
    }
}
