//! Pure token-count estimation and live tokens/sec metering.

use std::collections::VecDeque;
use std::time::Duration;

/// Per-character token cost weights.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextWeights {
    pub cjk: f64,
    pub letter: f64,
    pub digit: f64,
    pub whitespace: f64,
    pub other: f64,
}

impl TextWeights {
    pub const CLAUDE: Self = Self {
        cjk: 1.195,
        letter: 0.372,
        digit: 0.826,
        whitespace: 0.156,
        other: 0.933,
    };

    /// General weights; `cjk` is hand-set, unmeasured.
    pub const GENERAL: Self = Self {
        cjk: 0.7,
        letter: 0.227,
        digit: 0.8,
        whitespace: 0.0,
        other: 0.856,
    };

    pub fn for_model(model_id: &str) -> Self {
        if model_id.to_ascii_lowercase().contains("claude") {
            Self::CLAUDE
        } else {
            Self::GENERAL
        }
    }
}

/// Strategy for estimating the token cost of a text chunk.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TokenCounting {
    PerPiece { fallback: TextWeights },
    ByText(TextWeights),
}

impl TokenCounting {
    pub fn per_piece() -> Self {
        Self::PerPiece {
            fallback: TextWeights::GENERAL,
        }
    }

    pub fn per_piece_for_model(model_id: &str) -> Self {
        Self::PerPiece {
            fallback: TextWeights::for_model(model_id),
        }
    }

    pub fn for_model(model_id: &str) -> Self {
        Self::ByText(TextWeights::for_model(model_id))
    }

    pub fn estimate_tokens(&self, text: &str) -> f64 {
        if text.is_empty() {
            return 0.0;
        }
        match self {
            Self::PerPiece { fallback } => {
                if text.chars().count() > TokenMeter::PER_PIECE_MAX_CHARS {
                    Self::ByText(*fallback).estimate_tokens(text)
                } else {
                    1.0
                }
            }
            Self::ByText(weights) => text
                .chars()
                .map(|c| {
                    if c as u32 >= 0x2E80 {
                        weights.cjk
                    } else if c.is_alphabetic() {
                        weights.letter
                    } else if c.is_numeric() {
                        weights.digit
                    } else if c.is_whitespace() {
                        weights.whitespace
                    } else {
                        weights.other
                    }
                })
                .sum(),
        }
    }
}

/// Pure sliding-window tokens/sec meter. Callers pass monotonic timestamps.
#[derive(Debug, Clone)]
pub struct TokenMeter {
    counting: TokenCounting,
    samples: VecDeque<(Duration, f64)>,
    segment_start: Option<Duration>,
}

impl TokenMeter {
    pub const WINDOW: Duration = Duration::from_secs(3);
    pub const LEAD_IN: Duration = Duration::from_millis(300);
    pub const MIN_SPAN: Duration = Duration::from_secs(1);
    pub const MIN_SAMPLES: usize = 5;
    pub const MAX_GAP: Duration = Duration::from_secs(2);
    pub const MAX_SAMPLES: usize = 1024;
    pub const PER_PIECE_MAX_CHARS: usize = 24;

    pub fn new(counting: TokenCounting) -> Self {
        Self {
            counting,
            samples: VecDeque::new(),
            segment_start: None,
        }
    }

    pub fn set_counting(&mut self, counting: TokenCounting) {
        if counting != self.counting {
            self.counting = counting;
            self.reset();
        }
    }

    pub fn reset(&mut self) {
        self.samples.clear();
        self.segment_start = None;
    }

    pub fn record(&mut self, now: Duration, text: &str) -> Option<f32> {
        if text.is_empty() {
            return None;
        }
        if let Some(last) = self.samples.back() {
            if now < last.0 {
                return None;
            }
            if now.saturating_sub(last.0) > Self::MAX_GAP {
                self.reset();
            }
        }
        match self.segment_start {
            None => {
                self.segment_start = Some(now);
                self.samples.push_back((now, 0.0));
                return None;
            }
            Some(start) if now.saturating_sub(start) < Self::LEAD_IN => {
                self.samples.clear();
                self.samples.push_back((now, 0.0));
                return None;
            }
            Some(_) => {}
        }
        let tokens = self.counting.estimate_tokens(text);
        self.samples.push_back((now, tokens));
        while self.samples.len() > Self::MAX_SAMPLES
            || self
                .samples
                .front()
                .is_some_and(|s| now.saturating_sub(s.0) > Self::WINDOW)
        {
            self.samples.pop_front();
        }
        if self.samples.len() < Self::MIN_SAMPLES {
            return None;
        }
        let span = self
            .samples
            .back()?
            .0
            .saturating_sub(self.samples.front()?.0);
        if span < Self::MIN_SPAN {
            return None;
        }
        let tokens: f64 = self.samples.iter().skip(1).map(|s| s.1).sum();
        let rate = (tokens / span.as_secs_f64()) as f32;
        (rate.is_finite() && rate >= 0.0).then_some(rate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn letter_weight(weight: f64) -> TokenCounting {
        TokenCounting::ByText(TextWeights {
            cjk: 0.0,
            letter: weight,
            digit: 0.0,
            whitespace: 0.0,
            other: 0.0,
        })
    }

    #[test]
    fn chunking_invariance() {
        let counting = TokenCounting::ByText(TextWeights::CLAUDE);
        let text = "hello 世界 123! \t\n emoji 😀";
        let whole = counting.estimate_tokens(text);
        let chunks = ["hello ", "世界 ", "123! ", "\t\n emoji ", "😀"];
        let sum: f64 = chunks
            .iter()
            .map(|chunk| counting.estimate_tokens(chunk))
            .sum();
        assert!((whole - sum).abs() < 1e-9, "{whole} vs {sum}");
    }

    #[test]
    fn deterministic_replay() {
        let mut a = TokenMeter::new(letter_weight(0.5));
        let mut b = TokenMeter::new(letter_weight(0.5));
        let text = "abcd";
        let mut rates_a = Vec::new();
        let mut rates_b = Vec::new();
        for step in 0..40u64 {
            let now = ms(step * 100);
            rates_a.push(a.record(now, text));
            rates_b.push(b.record(now, text));
        }
        assert_eq!(rates_a, rates_b);
        assert!(rates_a.iter().any(Option::is_some));
    }

    #[test]
    fn warm_up() {
        let mut meter = TokenMeter::new(letter_weight(1.0));
        let text = "aaaa";
        assert_eq!(meter.record(ms(0), text), None);
        // Lead-in replaces baseline rather than counting samples.
        assert_eq!(meter.record(ms(200), text), None);
        assert_eq!(meter.samples.len(), 1);
        // Fewer than MIN_SAMPLES.
        assert_eq!(meter.record(ms(400), text), None);
        assert_eq!(meter.record(ms(500), text), None);
        assert_eq!(meter.record(ms(600), text), None);
        // Five samples so far? baseline@200 + 400,500,600 = 4.
        assert_eq!(meter.samples.len(), 4);
        // Span still under 1s with 5 samples.
        assert_eq!(meter.record(ms(800), text), None);
        assert_eq!(meter.samples.len(), 5);
        // Now span >= 1s and enough samples.
        let rate = meter.record(ms(1200), text).expect("warmed up");
        assert!(rate.is_finite() && rate > 0.0);
    }

    #[test]
    fn gap_resets_segment() {
        let mut meter = TokenMeter::new(letter_weight(1.0));
        let text = "aaaa";
        let mut rate = None;
        for step in 0..20u64 {
            rate = meter.record(ms(step * 100), text);
        }
        assert!(rate.is_some());
        // Gap larger than MAX_GAP resets, then starts a new baseline segment.
        assert_eq!(meter.record(ms(4000), text), None);
        assert_eq!(meter.samples.len(), 1);
        assert_eq!(meter.samples.front().map(|s| s.0), Some(ms(4000)));
        assert!(meter.samples.front().is_some_and(|s| s.1 == 0.0));
    }

    #[test]
    fn reset_clears_state() {
        let mut meter = TokenMeter::new(letter_weight(1.0));
        for step in 0..20u64 {
            meter.record(ms(step * 100), "aaaa");
        }
        assert!(!meter.samples.is_empty());
        meter.reset();
        assert!(meter.samples.is_empty());
        assert!(meter.segment_start.is_none());
        assert_eq!(meter.record(ms(5000), "aaaa"), None);
        assert_eq!(meter.samples.len(), 1);
    }

    #[test]
    fn buffer_cap_enforced() {
        let mut meter = TokenMeter::new(letter_weight(1.0));
        let mut last = None;
        for step in 0..2000u64 {
            last = meter.record(ms(step), "aaaa");
            assert!(meter.samples.len() <= TokenMeter::MAX_SAMPLES);
        }
        assert!(meter.samples.len() <= TokenMeter::MAX_SAMPLES);
        let rate = last.expect("rate after cap");
        assert!(rate.is_finite() && rate >= 0.0);
    }

    #[test]
    fn zero_elapsed_and_backwards_timestamps_safe() {
        let mut meter = TokenMeter::new(letter_weight(1.0));
        assert_eq!(meter.record(ms(1000), "aaaa"), None);
        // Repeated identical timestamps: zero span, no NaN/Inf.
        for _ in 0..10 {
            let rate = meter.record(ms(1000), "aaaa");
            assert!(rate.is_none_or(|r| r.is_finite() && r >= 0.0));
        }
        // Backwards timestamp ignored.
        assert_eq!(meter.record(ms(500), "aaaa"), None);
        for step in 0..20u64 {
            let rate = meter.record(ms(1000 + step * 100), "aaaa");
            assert!(rate.is_none_or(|r| r.is_finite() && r >= 0.0));
        }
    }

    #[test]
    fn empty_text_ignored() {
        let mut by_text = TokenMeter::new(letter_weight(1.0));
        assert_eq!(by_text.record(ms(0), ""), None);
        assert!(by_text.samples.is_empty());

        let mut per_piece = TokenMeter::new(TokenCounting::per_piece());
        assert_eq!(per_piece.record(ms(0), ""), None);
        assert!(per_piece.samples.is_empty());
    }

    #[test]
    fn backlog_burst_has_no_spike() {
        let mut meter = TokenMeter::new(letter_weight(0.2));
        // Start segment.
        assert_eq!(meter.record(ms(0), "x"), None);
        // 858 tokens (4290 chars * 0.2) at 100ms and 250ms, inside lead-in.
        let burst = "a".repeat(4290);
        assert_eq!(meter.record(ms(100), &burst), None);
        assert_eq!(meter.record(ms(250), &burst), None);
        let steady = "a".repeat(109); // 21.8 tokens
        let mut last = None;
        let mut saw = false;
        for step in 0..21u64 {
            let now = ms(350 + step * 100);
            let rate = meter.record(now, &steady);
            if let Some(rate) = rate {
                saw = true;
                assert!(rate.is_finite());
                assert!((rate - 218.0).abs() < 2.0, "rate spiked to {rate}");
            }
            last = rate;
        }
        assert!(saw);
        assert!(last.is_some());
    }

    #[test]
    fn per_piece_threshold() {
        let counting = TokenCounting::per_piece();
        let short: String = "a".repeat(24);
        let long: String = "a".repeat(25);
        assert_eq!(counting.estimate_tokens(&short), 1.0);
        let expected = TokenCounting::ByText(TextWeights::GENERAL).estimate_tokens(&long);
        assert!((counting.estimate_tokens(&long) - expected).abs() < 1e-12);
        let counting = TokenCounting::per_piece_for_model("claude-sonnet");
        let long_model = "a".repeat(25);
        let expected_model =
            TokenCounting::ByText(TextWeights::CLAUDE).estimate_tokens(&long_model);
        assert!((counting.estimate_tokens(&long_model) - expected_model).abs() < 1e-12);
        assert_eq!(counting.estimate_tokens(""), 0.0);
    }

    #[test]
    fn character_class_ordering() {
        for weights in [TextWeights::CLAUDE, TextWeights::GENERAL] {
            let counting = TokenCounting::ByText(weights);
            // CJK, letter, digit, whitespace, other.
            assert_eq!(counting.estimate_tokens("中"), weights.cjk);
            assert_eq!(counting.estimate_tokens("A"), weights.letter);
            assert_eq!(counting.estimate_tokens("1"), weights.digit);
            assert_eq!(counting.estimate_tokens(" "), weights.whitespace);
            assert_eq!(counting.estimate_tokens("!"), weights.other);
            // CJK threshold wins even for alphabetic code points above 0x2E80.
            let cjk_alpha = char::from_u32(0x3400).unwrap();
            assert_eq!(
                counting.estimate_tokens(&cjk_alpha.to_string()),
                weights.cjk
            );
        }
    }

    #[test]
    fn model_weight_selection() {
        assert_eq!(TextWeights::for_model("claude-sonnet"), TextWeights::CLAUDE);
        assert_eq!(TextWeights::for_model("CLAUDE-opus"), TextWeights::CLAUDE);
        assert_eq!(TextWeights::for_model("gpt-5"), TextWeights::GENERAL);
        assert_eq!(
            TokenCounting::for_model("claude-opus"),
            TokenCounting::ByText(TextWeights::CLAUDE)
        );
        assert_eq!(
            TokenCounting::per_piece_for_model("gpt-5"),
            TokenCounting::PerPiece {
                fallback: TextWeights::GENERAL
            }
        );
        let mut meter = TokenMeter::new(TokenCounting::for_model("gpt-5"));
        meter.set_counting(TokenCounting::for_model("claude-opus"));
        assert_eq!(meter.counting, TokenCounting::ByText(TextWeights::CLAUDE));
        // Same counting does not reset state.
        meter.record(ms(0), "hello");
        let before = meter.samples.len();
        meter.set_counting(TokenCounting::ByText(TextWeights::CLAUDE));
        assert_eq!(meter.samples.len(), before);
    }
}
