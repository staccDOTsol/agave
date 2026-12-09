use super::H8;

// The incoming relation is the high local word XOR the previous low word.
// The remaining three bytes depend only on the current input byte.
const BYTE_POINTS: [u32; 256] = {
    let mut table = [0; 256];
    let mut i = 0;
    while i < 256 {
        let high = H8[i >> 4];
        let low = H8[i & 15];
        table[i] = u32::from_le_bytes([high, high, low, low ^ high]);
        i += 1;
    }
    table
};

pub(crate) fn append_points(bytes: &[u8], previous: u8, offset: u8, out: &mut Vec<u8>) -> u8 {
    out.reserve(bytes.len() * 4);
    #[cfg(target_arch = "aarch64")]
    if bytes.len() >= 16 && std::arch::is_aarch64_feature_detected!("neon") {
        // SAFETY: the runtime feature check selects the NEON implementation.
        return unsafe { append_neon(bytes, previous, offset, out) };
    }
    #[cfg(target_arch = "x86_64")]
    if bytes.len() >= 16 && std::arch::is_x86_feature_detected!("ssse3") {
        // SAFETY: the runtime feature check selects the SSSE3 implementation.
        return unsafe { append_ssse3(bytes, previous, offset, out) };
    }
    append_scalar(bytes, previous, offset, out)
}

fn append_scalar(bytes: &[u8], previous: u8, offset: u8, out: &mut Vec<u8>) -> u8 {
    let mask = u32::from_le_bytes([offset; 4]);
    let mut previous_low = previous & 15;
    for &byte in bytes {
        let incoming = u32::from(H8[usize::from(previous_low)]) << 8;
        let points = BYTE_POINTS[usize::from(byte)] ^ incoming ^ mask;
        out.extend_from_slice(&points.to_le_bytes());
        previous_low = byte & 15;
    }
    previous_low
}

// Each input byte emits the high word, its incoming relation, the low word,
// and its incoming relation. The last low word carries across vector blocks.
#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
unsafe fn append_neon(bytes: &[u8], previous: u8, offset: u8, out: &mut Vec<u8>) -> u8 {
    use std::arch::aarch64::*;
    let (blocks, tail) = bytes.as_chunks::<16>();
    let mut prior = vdupq_n_u8(H8[usize::from(previous & 15)]);
    let mask = vdupq_n_u8(offset);
    // SAFETY: the table and input blocks each contain 16 bytes. Each store
    // writes four interleaved 16-byte lanes to the 64-byte output array.
    let table = unsafe { vld1q_u8(H8.as_ptr()) };
    for block in blocks {
        let input = unsafe { vld1q_u8(block.as_ptr()) };
        let high = vqtbl1q_u8(table, vshrq_n_u8::<4>(input));
        let low = vqtbl1q_u8(table, vandq_u8(input, vdupq_n_u8(15)));
        let high_stored = veorq_u8(high, mask);
        let low_stored = veorq_u8(low, mask);
        let words = uint8x16x4_t(
            high_stored,
            veorq_u8(high_stored, vextq_u8::<15>(prior, low)),
            low_stored,
            veorq_u8(low_stored, high),
        );
        let mut encoded = [0; 64];
        unsafe { vst4q_u8(encoded.as_mut_ptr(), words) };
        out.extend_from_slice(&encoded);
        prior = low;
    }
    append_scalar(tail, blocks.last().map_or(previous, |b| b[15]), offset, out)
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "ssse3")]
unsafe fn append_ssse3(bytes: &[u8], previous: u8, offset: u8, out: &mut Vec<u8>) -> u8 {
    use std::arch::x86_64::*;
    let (blocks, tail) = bytes.as_chunks::<16>();
    let mut prior = _mm_set1_epi8(H8[usize::from(previous & 15)] as i8);
    let mask = _mm_set1_epi8(offset as i8);
    let nibble = _mm_set1_epi8(15);
    // SAFETY: unaligned loads read exactly the 16 bytes in the table or block.
    let table = unsafe { _mm_loadu_si128(H8.as_ptr().cast()) };
    for block in blocks {
        let input = unsafe { _mm_loadu_si128(block.as_ptr().cast()) };
        let high = _mm_shuffle_epi8(table, _mm_and_si128(_mm_srli_epi16::<4>(input), nibble));
        let low = _mm_shuffle_epi8(table, _mm_and_si128(input, nibble));
        let high_stored = _mm_xor_si128(high, mask);
        let low_stored = _mm_xor_si128(low, mask);
        let incoming = _mm_xor_si128(high_stored, _mm_alignr_epi8::<15>(low, prior));
        let within = _mm_xor_si128(low_stored, high);
        let hi0 = _mm_unpacklo_epi8(high_stored, incoming);
        let hi1 = _mm_unpackhi_epi8(high_stored, incoming);
        let lo0 = _mm_unpacklo_epi8(low_stored, within);
        let lo1 = _mm_unpackhi_epi8(low_stored, within);
        let mut encoded = [[0u8; 16]; 4];
        let lanes = [
            _mm_unpacklo_epi16(hi0, lo0),
            _mm_unpackhi_epi16(hi0, lo0),
            _mm_unpacklo_epi16(hi1, lo1),
            _mm_unpackhi_epi16(hi1, lo1),
        ];
        for (dest, lane) in encoded.iter_mut().zip(lanes) {
            // SAFETY: each destination contains exactly 16 writable bytes.
            unsafe { _mm_storeu_si128(dest.as_mut_ptr().cast(), lane) };
        }
        out.extend_from_slice(encoded.as_flattened());
        prior = low;
    }
    append_scalar(tail, blocks.last().map_or(previous, |b| b[15]), offset, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vector_blocks_and_scalar_tails_append_the_same_ring() {
        let input: Vec<u8> = (0..512).map(|i| (i * 173 + i / 17) as u8).collect();
        for offset in [0, 3, 255] {
            for start in 0..16 {
                for len in (0..=65).chain([255, 256, 257]) {
                    let bytes = &input[start..start + len];
                    let previous = input[start + len];
                    let mut expected = vec![0xa5; start];
                    let mut actual = expected.clone();
                    let last = append_scalar(bytes, previous, offset, &mut expected);
                    assert_eq!(append_points(bytes, previous, offset, &mut actual), last);
                    assert_eq!(actual, expected);
                }
            }
        }
    }
}
