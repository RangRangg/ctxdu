use tiktoken_rs::{cl100k_base_singleton, o200k_base_singleton};

use crate::model::TokenizerKind;

#[derive(Debug, Clone, Copy)]
pub struct Tokenizer {
    kind: TokenizerKind,
}

impl Tokenizer {
    pub fn new(kind: TokenizerKind) -> Self {
        Self { kind }
    }

    pub fn kind(&self) -> TokenizerKind {
        self.kind
    }

    pub fn count(&self, text: &str) -> usize {
        if text.is_empty() {
            return 0;
        }
        // encode_ordinary treats literal special-token strings as plain text instead of failing.
        match self.kind {
            TokenizerKind::O200k => o200k_base_singleton().encode_ordinary(text).len(),
            TokenizerKind::Cl100k => cl100k_base_singleton().encode_ordinary(text).len(),
            TokenizerKind::Estimate => estimate_tokens(text),
        }
    }
}

/// Fast, dependency-free token estimate when avoiding BPE vocabulary initialization.
pub fn estimate_tokens(text: &str) -> usize {
    let mut total = 0usize;
    let mut ascii_word_len = 0usize;

    let flush_word = |len: &mut usize, acc: &mut usize| {
        if *len > 0 {
            *acc += (*len).div_ceil(4);
            *len = 0;
        }
    };

    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            ascii_word_len += 1;
        } else if ch.is_ascii_whitespace() {
            flush_word(&mut ascii_word_len, &mut total);
        } else {
            flush_word(&mut ascii_word_len, &mut total);
            total += 1;
        }
    }
    flush_word(&mut ascii_word_len, &mut total);

    total.max(1)
}

pub fn normalize_text(text: &str) -> String {
    text.replace("\r\n", "\n").trim().to_string()
}

/// Deterministic 64-bit FNV-1a hash used to bucket duplicate-file candidates.
pub fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_empty_and_special_tokens() {
        let tok = Tokenizer::new(TokenizerKind::O200k);
        assert_eq!(tok.count(""), 0);
        assert!(tok.count("hello <|endoftext|> world") > 0);
    }

    #[test]
    fn estimate_scales_with_input() {
        assert_eq!(Tokenizer::new(TokenizerKind::Estimate).count(""), 0);
        let short = estimate_tokens("hello world");
        let long = estimate_tokens("hello world ".repeat(50).trim());
        assert!(long > short * 20);
    }

    #[test]
    fn normalize_unifies_line_endings() {
        assert_eq!(normalize_text("a\r\nb\r\n"), "a\nb");
        assert_eq!(fnv1a_64(b"same"), fnv1a_64(b"same"));
        assert_ne!(fnv1a_64(b"same"), fnv1a_64(b"diff"));
    }
}
