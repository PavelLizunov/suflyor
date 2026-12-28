//! An immutable description of the *only* input an early GigaAM pass can replace.
//! The live buffer is append-only until it is moved out at the VAD boundary.
//! Re-check the appended samples at commit, including the last block. A quiet
//! microphone, codec noise or a whispered correction need not be digital zero.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SilentTail {
    heard: usize,
    predicted: usize,
}

impl SilentTail {
    /// On a voiced block, a sufficiently long run of exact zeros can
    /// precede the first fully silent block. The normal VAD still sets the
    /// actual boundary, so the predicted padding does not shrink here.
    pub(super) fn silence(last_block: &[i16], minimum: usize) -> Option<&[i16]> {
        if minimum == 0 {
            return None;
        }
        let tail = last_block.get(last_block.len().checked_sub(minimum)?..)?;
        tail.iter().all(|&s| s == 0).then_some(tail)
    }

    /// The caller supplies the remaining sample count to the unchanged VAD
    /// deadline. Leave forced cuts, background audio and overflows alone.
    pub(super) fn predict(
        heard: usize,
        last_block: &[i16],
        remaining: usize,
        limit: usize,
    ) -> Option<Self> {
        let predicted = heard.checked_add(remaining)?;
        if remaining == 0
            || predicted >= limit
            || last_block.is_empty()
            || last_block.len() > heard
            || last_block.iter().any(|&sample| sample != 0)
        {
            return None;
        }
        Some(Self { heard, predicted })
    }

    pub(super) fn padded_len(self) -> usize {
        self.predicted
    }

    /// Check every sample *after* the audio snapshot. No similarity threshold:
    /// a single changed sample forces a fresh recognition of the complete PCM.
    pub(super) fn matches(self, captured: &[i16]) -> bool {
        captured.len() == self.predicted && captured[self.heard..].iter().all(|&sample| sample == 0)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;

    #[test]
    fn only_the_identical_append_only_buffer_is_eligible() {
        let mut pcm = vec![300, -300, 0, 0];
        let plan = SilentTail::predict(pcm.len(), &pcm[2..], 6, 11).unwrap();
        assert_eq!(plan.padded_len(), 10);
        for _ in 0..6 {
            assert!(!plan.matches(&pcm));
            pcm.push(0);
        }
        assert!(plan.matches(&pcm));
        for i in 4..10 {
            for changed in [i16::MIN, -1, 1, i16::MAX] {
                pcm[i] = changed;
                assert!(!plan.matches(&pcm));
            }
            pcm[i] = 0;
        }
        pcm.push(0);
        assert!(!plan.matches(&pcm));
    }

    #[test]
    fn no_lookahead_on_a_short_zero_crossing() {
        assert_eq!(SilentTail::silence(&[9, -4, 0, 0, 0], 3), Some(&[0; 3][..]));
        for block in [&[0, 0][..], &[0, 0, 2], &[0, 1, 0], &[1, 0, 0]] {
            assert!(SilentTail::silence(block, 3).is_none());
        }
        assert!(SilentTail::silence(&[0, 0], 0).is_none());
    }

    #[test]
    fn skip_noise_cap_and_overflow() {
        for block in [&[][..], &[0, 1], &[-1, 0], &[0, 0, 0, 0, 0]] {
            assert!(SilentTail::predict(4, block, 2, 9).is_none());
        }
        assert!(SilentTail::predict(4, &[0], 0, 9).is_none());
        assert!(SilentTail::predict(7, &[0], 2, 9).is_none());
        assert!(SilentTail::predict(8, &[0], 2, 9).is_none());
        assert!(SilentTail::predict(usize::MAX, &[0], 2, 9).is_none());
    }
}
