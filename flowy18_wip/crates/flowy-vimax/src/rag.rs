//! Novel chunk retrieval. Port of 1.7.7 `nomi-vimax/src/rag.rs` BM25 path.
//! Embeddings stay optional; BM25 with CJK overlapping 2-grams is the default.

use std::collections::{HashMap, HashSet};

fn cmp_f32_desc(left: f32, right: f32) -> std::cmp::Ordering {
    right.partial_cmp(&left).unwrap_or(std::cmp::Ordering::Less)
}

/// Retrieve top chunks for an event query.
#[must_use]
pub fn retrieve_relevant_chunks(
    query: &str,
    chunks: &[String],
    top_k: usize,
) -> Vec<String> {
    if chunks.is_empty() || top_k == 0 {
        return Vec::new();
    }
    if chunks.len() <= top_k {
        return chunks.to_vec();
    }
    let candidate_n = retrieval_candidate_n(chunks.len(), top_k);
    bm25_rank(query, chunks, candidate_n)
        .into_iter()
        .take(top_k)
        .map(|(index, _)| chunks[index].clone())
        .collect()
}

fn retrieval_candidate_n(chunk_len: usize, top_k: usize) -> usize {
    if chunk_len == 0 || top_k == 0 {
        return 0;
    }
    let upper = chunk_len.min(12);
    let lower = top_k.min(upper);
    top_k.saturating_mul(3).clamp(lower, upper)
}

/// Okapi BM25 ranking.
#[must_use]
pub fn bm25_rank(
    query: &str,
    chunks: &[String],
    top_n: usize,
) -> Vec<(usize, f32)> {
    let k1 = 1.5_f32;
    let b = 0.75_f32;
    let docs: Vec<Vec<String>> =
        chunks.iter().map(|chunk| tokenize(chunk)).collect();
    let avgdl = if docs.is_empty() {
        0.0
    } else {
        docs.iter().map(|doc| doc.len() as f32).sum::<f32>() / docs.len() as f32
    };
    let mut df: HashMap<String, usize> = HashMap::new();
    for doc in &docs {
        let mut seen = HashSet::new();
        for token in doc {
            if seen.insert(token.clone()) {
                *df.entry(token.clone()).or_default() += 1;
            }
        }
    }
    let n = docs.len() as f32;
    let q_tokens = tokenize(query);
    let mut scored: Vec<(usize, f32)> = docs
        .iter()
        .enumerate()
        .map(|(index, doc)| {
            let mut tf: HashMap<&str, f32> = HashMap::new();
            for token in doc {
                *tf.entry(token.as_str()).or_default() += 1.0;
            }
            let dl = doc.len() as f32;
            let mut score = 0.0_f32;
            for qt in &q_tokens {
                let f = *tf.get(qt.as_str()).unwrap_or(&0.0);
                if f <= 0.0 {
                    continue;
                }
                let ni = *df.get(qt).unwrap_or(&0) as f32;
                let idf = ((n - ni + 0.5) / (ni + 0.5)).ln_1p().max(0.0);
                let denom = k1.mul_add(1.0 - b + b * dl / avgdl.max(1.0), f);
                score += idf * (f * (k1 + 1.0)) / denom;
            }
            (index, score)
        })
        .collect();
    scored.sort_by(|left, right| cmp_f32_desc(left.1, right.1));
    scored.truncate(top_n);
    scored
}

#[must_use]
pub fn tokenize(text: &str) -> Vec<String> {
    let lower = text.to_lowercase();
    let chars: Vec<char> = lower.chars().collect();
    let mut out = Vec::new();
    let mut i = 0_usize;
    while i < chars.len() {
        if is_cjk_char(chars[i]) {
            let run_start = i;
            while i < chars.len() && is_cjk_char(chars[i]) {
                i += 1;
            }
            let run = &chars[run_start..i];
            if run.len() == 1 {
                out.push(run[0].to_string());
            } else {
                for j in 0..run.len().saturating_sub(1) {
                    out.push(format!("{}{}", run[j], run[j + 1]));
                }
            }
        } else if chars[i].is_ascii_alphanumeric() {
            let start = i;
            i += 1;
            while i < chars.len() && chars[i].is_ascii_alphanumeric() {
                i += 1;
            }
            let token: String = chars[start..i].iter().collect();
            if token.len() > 1 {
                out.push(token);
            }
        } else {
            i += 1;
        }
    }
    out
}

const fn is_cjk_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{4E00}'..='\u{9FFF}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{F900}'..='\u{FAFF}'
            | '\u{3007}'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bm25_chinese_query_matches_bigram_chunk() {
        let chunks = vec!["张三走进客栈，要了一碗面。".to_string()];
        let ranked = bm25_rank("张三", &chunks, 1);
        assert_eq!(ranked.len(), 1);
        assert_eq!(ranked[0].0, 0);
        assert!(ranked[0].1 > 0.0);
    }

    #[test]
    fn retrieve_returns_the_only_chunk_when_top_k_is_larger() {
        let chunks = vec!["全本压缩后的小说".to_string()];
        let got = retrieve_relevant_chunks("开场", &chunks, 5);
        assert_eq!(got, chunks);
    }
}
