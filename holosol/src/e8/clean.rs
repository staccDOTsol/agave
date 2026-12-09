use super::EXACT_NIBBLE;
#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
use super::H8;

// Bits 0, 1, 2 and 4 evaluate the affine H8 codeword at zero and at each
// basis vector. They uniquely identify one of the sixteen codewords.
#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
const CODES: [u8; 16] = {
    let mut codes = [0; 16];
    let mut i = 0;
    while i < H8.len() {
        let word = H8[i];
        codes[((word & 7) | ((word >> 1) & 8)) as usize] = word;
        i += 1;
    }
    codes
};
#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
const NIBBLES: [u8; 16] = {
    let mut nibbles = [0; 16];
    let mut i = 0;
    while i < 16 {
        nibbles[i] = EXACT_NIBBLE[CODES[i] as usize];
        i += 1;
    }
    nibbles
};

pub(super) fn decode<const OFFSET: u8>(words: &[[u8; 4]], out: &mut [u8], previous: u8) -> bool {
    debug_assert_eq!(words.len(), out.len());
    #[cfg(target_arch = "aarch64")]
    if words.len() >= 16 && std::arch::is_aarch64_feature_detected!("neon") {
        // SAFETY: runtime detection enables NEON before entering the implementation.
        return unsafe { neon::<OFFSET>(words, out, previous) };
    }
    #[cfg(target_arch = "x86_64")]
    if words.len() >= 16 && std::arch::is_x86_feature_detected!("ssse3") {
        // SAFETY: runtime detection enables SSSE3 before entering the implementation.
        return unsafe { ssse3::<OFFSET>(words, out, previous) };
    }
    scalar::<OFFSET>(words, out, previous)
}

fn scalar<const OFFSET: u8>(words: &[[u8; 4]], out: &mut [u8], mut previous: u8) -> bool {
    for (pair, byte) in words.iter().zip(out) {
        let high = EXACT_NIBBLE[usize::from(pair[0] ^ OFFSET)];
        let low = EXACT_NIBBLE[usize::from(pair[2] ^ OFFSET)];
        if (high | low) > 0xf
            || pair[1] ^ OFFSET != previous ^ pair[0]
            || pair[3] ^ OFFSET != pair[0] ^ pair[2]
        {
            return false;
        }
        *byte = (high << 4) | low;
        previous = pair[2];
    }
    true
}

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
unsafe fn neon<const OFFSET: u8>(words: &[[u8; 4]], out: &mut [u8], previous: u8) -> bool {
    use std::arch::aarch64::*;
    let (blocks, tail) = words.as_chunks::<16>();
    let (dest, remaining) = out.as_chunks_mut::<16>();
    // SAFETY: both tables contain sixteen bytes.
    let codes = unsafe { vld1q_u8(CODES.as_ptr()) };
    let nibbles = unsafe { vld1q_u8(NIBBLES.as_ptr()) };
    let offset = vdupq_n_u8(OFFSET);
    let index = |w| {
        vorrq_u8(
            vandq_u8(w, vdupq_n_u8(7)),
            vandq_u8(vshrq_n_u8::<1>(w), vdupq_n_u8(8)),
        )
    };
    let mut errors = vdupq_n_u8(0);
    let mut prior = vdupq_n_u8(previous ^ OFFSET);
    for (block, dest) in blocks.iter().zip(dest) {
        // SAFETY: block consists of exactly sixteen four-byte points.
        let lanes = unsafe { vld4q_u8(block.as_ptr().cast()) };
        let high = veorq_u8(lanes.0, offset);
        let low = veorq_u8(lanes.2, offset);
        let hi = index(high);
        let lo = index(low);
        let bad_hi = veorq_u8(high, vqtbl1q_u8(codes, hi));
        let bad_lo = veorq_u8(low, vqtbl1q_u8(codes, lo));
        let incoming = veorq_u8(veorq_u8(lanes.1, lanes.0), vextq_u8::<15>(prior, low));
        let within = veorq_u8(veorq_u8(lanes.3, lanes.0), low);
        errors = vorrq_u8(
            errors,
            vorrq_u8(vorrq_u8(bad_hi, bad_lo), vorrq_u8(incoming, within)),
        );
        let decoded = vorrq_u8(
            vshlq_n_u8::<4>(vqtbl1q_u8(nibbles, hi)),
            vqtbl1q_u8(nibbles, lo),
        );
        // SAFETY: dest holds exactly sixteen decoded bytes.
        unsafe { vst1q_u8(dest.as_mut_ptr(), decoded) };
        prior = low;
    }
    vmaxvq_u8(errors) == 0
        && scalar::<OFFSET>(
            tail,
            remaining,
            blocks.last().map_or(previous, |b| b[15][2]),
        )
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "ssse3")]
unsafe fn ssse3<const OFFSET: u8>(words: &[[u8; 4]], out: &mut [u8], previous: u8) -> bool {
    use std::arch::x86_64::*;
    let (blocks, tail) = words.as_chunks::<16>();
    let (dest, remaining) = out.as_chunks_mut::<16>();
    // SAFETY: unaligned loads cover exactly the sixteen bytes of each table.
    let codes = unsafe { _mm_loadu_si128(CODES.as_ptr().cast()) };
    let nibbles = unsafe { _mm_loadu_si128(NIBBLES.as_ptr().cast()) };
    let index = |w| {
        _mm_or_si128(
            _mm_and_si128(w, _mm_set1_epi8(7)),
            _mm_and_si128(_mm_srli_epi16::<1>(w), _mm_set1_epi8(8)),
        )
    };
    let mut errors = _mm_setzero_si128();
    let mut prior = _mm_set1_epi8((previous ^ OFFSET) as i8);
    for (block, dest) in blocks.iter().zip(dest) {
        let gather = _mm_setr_epi8(0, 4, 8, 12, 1, 5, 9, 13, 2, 6, 10, 14, 3, 7, 11, 15);
        // Within each group of four points, gather the four consecutive bytes
        // for each lane. Transposing the resulting dwords yields sixteen points.
        let [a, b, c, d] = std::array::from_fn(|i| {
            let part = &block[4 * i..4 * i + 4];
            // SAFETY: each part is four consecutive four-byte points.
            _mm_shuffle_epi8(unsafe { _mm_loadu_si128(part.as_ptr().cast()) }, gather)
        });
        let ab0 = _mm_unpacklo_epi32(a, b);
        let cd0 = _mm_unpacklo_epi32(c, d);
        let ab1 = _mm_unpackhi_epi32(a, b);
        let cd1 = _mm_unpackhi_epi32(c, d);
        let high_stored = _mm_unpacklo_epi64(ab0, cd0);
        let incoming_stored = _mm_unpackhi_epi64(ab0, cd0);
        let low_stored = _mm_unpacklo_epi64(ab1, cd1);
        let within_stored = _mm_unpackhi_epi64(ab1, cd1);
        let mask = _mm_set1_epi8(OFFSET as i8);
        let high = _mm_xor_si128(high_stored, mask);
        let low = _mm_xor_si128(low_stored, mask);
        let hi = index(high);
        let lo = index(low);
        let bad_hi = _mm_xor_si128(high, _mm_shuffle_epi8(codes, hi));
        let bad_lo = _mm_xor_si128(low, _mm_shuffle_epi8(codes, lo));
        let incoming = _mm_xor_si128(
            _mm_xor_si128(incoming_stored, high_stored),
            _mm_alignr_epi8::<15>(low, prior),
        );
        let within = _mm_xor_si128(_mm_xor_si128(within_stored, high_stored), low);
        errors = _mm_or_si128(
            errors,
            _mm_or_si128(_mm_or_si128(bad_hi, bad_lo), _mm_or_si128(incoming, within)),
        );
        let decoded = _mm_or_si128(
            _mm_slli_epi16::<4>(_mm_shuffle_epi8(nibbles, hi)),
            _mm_shuffle_epi8(nibbles, lo),
        );
        // SAFETY: dest holds exactly sixteen decoded bytes.
        unsafe { _mm_storeu_si128(dest.as_mut_ptr().cast(), decoded) };
        prior = low;
    }
    _mm_movemask_epi8(_mm_cmpeq_epi8(errors, _mm_setzero_si128())) == 0xffff
        && scalar::<OFFSET>(
            tail,
            remaining,
            blocks.last().map_or(previous, |b| b[15][2]),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::e8::{append_points, decode_clean_into};

    fn compare<const OFFSET: u8>(stored: &[u8], len: usize) {
        let (words, tail) = stored.as_chunks::<4>();
        assert!(tail.is_empty());
        let previous = words.last().map_or(0, |w| w[2]);
        let mut expected = vec![0xff; len];
        let mut actual = vec![0xaa; len];
        let clean = scalar::<OFFSET>(words, &mut expected, previous);
        assert_eq!(decode_clean_into::<OFFSET>(stored, &mut actual), clean);
        if clean {
            assert_eq!(actual, expected);
        }
    }

    fn check_offsets<const OFFSET: u8>() {
        let input: Vec<u8> = (0..512).map(|n| (n * 197 + n / 5) as u8).collect();
        for length in [0, 1, 15, 16, 17, 31, 32, 33, 64, 255, 256, 258] {
            let mut stored = Vec::new();
            let previous = input[..length].last().copied().unwrap_or(0);
            append_points(&input[..length], previous, OFFSET, &mut stored);
            compare::<OFFSET>(&stored, length);
            for i in 0..stored.len() {
                for bit in 0..8 {
                    stored[i] ^= 1 << bit;
                    compare::<OFFSET>(&stored, length);
                    stored[i] ^= 1 << bit;
                }
            }
        }
        let mut stored = Vec::new();
        append_points(&input, *input.last().unwrap(), OFFSET, &mut stored);
        for i in [0, 1, 2, 3, 59, 62, 64, 126, 127, 128, stored.len() - 2] {
            let original = stored[i];
            for word in 0..=255 {
                stored[i] = word;
                compare::<OFFSET>(&stored, input.len());
            }
            stored[i] = original;
        }
    }

    #[test]
    fn clean_codewords_and_damaged_lanes_match_the_scalar_checker() {
        check_offsets::<0>();
        check_offsets::<3>();
        check_offsets::<255>();
    }
}
