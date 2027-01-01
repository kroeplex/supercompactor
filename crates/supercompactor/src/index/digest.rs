//! A digest, to tell whether bytes are the ones that were there.

/// An odd number, so that multiplying by it loses nothing. Its bits are those of the golden
/// ratio, which spreads each bit that differs over the ones above it.
const MIXER: u64 = 0x9e37_79b9_7f4a_7c15;

/// Mixes eight more bytes into a digest. For any one digest, each word gives another one, and
/// for any one word, each digest does.
fn mix(digest: u64, word: [u8; 8]) -> u64 {
    let mixed = (digest ^ u64::from_le_bytes(word)).wrapping_mul(MIXER);

    mixed ^ (mixed >> 32)
}

/// A number that tells these bytes from others: for certain if they differ in one byte, and
/// almost for certain otherwise. It's no protection against someone who means to mislead it.
pub fn of(bytes: &[u8]) -> u64 {
    let (words, rest) = bytes.as_chunks();
    let mut last = [0; 8];
    last[..rest.len()].copy_from_slice(rest);

    let start = mix(MIXER, (bytes.len() as u64).to_le_bytes());
    let digest = words.iter().fold(start, |digest, word| mix(digest, *word));

    mix(digest, last)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn of_differs_if_any_byte_does_or_the_length() {
        let bytes: Vec<u8> = (0..21).collect();
        let whole = of(&bytes);

        for index in 0..bytes.len() {
            let mut changed = bytes.clone();

            for _ in 0..u8::MAX {
                changed[index] = changed[index].wrapping_add(1);
                assert_ne!(of(&changed), whole, "{index}");
            }

            assert_ne!(of(&bytes[..index]), whole, "{index}");
        }

        assert_ne!(of(&[0; 8]), of(&[0; 9]));
        assert_ne!(of(&[]), of(&[0]));
    }
}
