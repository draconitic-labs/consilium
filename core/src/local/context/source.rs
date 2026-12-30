//! Ranking for the interior of a numbered Rust source observation.
use serde_json::Value;
use std::path::Path;

pub(super) fn numbered_read(raw: &[Value], i: usize) -> bool {
    let result = &raw[i];
    if result["name"] != "read_file"
        || !super::content(result)
            .split_once('\t')
            .is_some_and(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    {
        return false;
    }
    // Only the paired call supplies the source path, including in a batch.
    let Some(start) = raw[..i].iter().rposition(|m| m["role"] != "tool") else {
        return false;
    };
    let call = &raw[start]["tool_calls"][i - start - 1];
    let function = &call["function"];
    call["id"].is_string()
        && call["id"] == result["tool_call_id"]
        && function["name"] == "read_file"
        && function["arguments"]
            .as_str()
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
            .is_some_and(|args| {
                args["byte_offset"].is_null()
                    && args["path"]
                        .as_str()
                        .and_then(|s| Path::new(s).extension())
                        .is_some_and(|ext| ext == "rs")
            })
}

/// BM25 over just the lines competing for the interior excerpt. Each line
/// contributes at most once to the document frequency of a query term.
pub(super) struct Weights<'a> {
    terms: Vec<(&'a str, f64)>,
    mean: f64,
}

impl<'a> Weights<'a> {
    pub(super) fn new(middle: &str, terms: &'a [String]) -> Self {
        let mut freq = vec![0usize; terms.len()];
        let (mut count, mut bytes) = (0usize, 0usize);
        for line in middle.lines() {
            count += 1;
            bytes += line.len();
            let lower = line.to_ascii_lowercase();
            for (df, term) in freq.iter_mut().zip(terms) {
                *df += usize::from(lower.contains(term.as_str()));
            }
        }
        let mean = (bytes as f64 / count.max(1) as f64).max(1.0);
        let terms = terms
            .iter()
            .zip(freq)
            .map(|(term, df)| {
                let weight = (1.0 + ((count - df) as f64 + 0.5) / (df as f64 + 0.5)).ln();
                (term.as_str(), weight)
            })
            .collect();
        Self { terms, mean }
    }

    pub(super) fn score(&self, line: &str, diagnostic: bool) -> u64 {
        const DECL: [&str; 8] = [
            "fn ", "struct ", "enum ", "trait ", "def ", "class ", "type ", "const ",
        ];
        let word = |b: &u8| b.is_ascii_alphanumeric() || *b == b'_';
        let length = 1.2 * (0.25 + 0.75 * line.len() as f64 / self.mean);
        let mut lexical = 0.0;
        let (mut boundaries, mut named, mut identifier) = (0, false, false);
        for &(term, weight) in &self.terms {
            let mut hits = 0;
            let mut whole = false;
            for (at, _) in line.match_indices(term) {
                hits += 1;
                let before = &line[..at];
                named |= DECL.iter().any(|prefix| before.ends_with(prefix));
                whole |= !before.as_bytes().last().is_some_and(word)
                    && !line.as_bytes().get(at + term.len()).is_some_and(word);
            }
            if hits > 0 {
                boundaries += usize::from(whole);
                identifier |= term.contains('_') || term.bytes().any(|b| b.is_ascii_digit());
                lexical += weight * 2.2 * hits as f64 / (hits as f64 + length);
            }
        }
        // Preserve diagnostic hits and favor declarations and intact identifiers.
        let score = (lexical + u8::from(diagnostic) as f64)
            * (1.0
                + 0.25 * boundaries as f64
                + u8::from(named) as f64
                + 0.25 * u8::from(identifier) as f64);
        // Nonnegative finite scores have the same order as their IEEE bits.
        score.to_bits()
    }
}
