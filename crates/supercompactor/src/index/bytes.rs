//! How an index's values are written to its file and read back: numbers are little-endian, and
//! a text or a list follows its length.

use std::collections::BTreeMap;
use std::collections::BTreeSet;

use chrono::DateTime;
use chrono::Utc;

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
pub fn digest(bytes: &[u8]) -> u64 {
    let (words, rest) = bytes.as_chunks();
    let mut last = [0; 8];
    last[..rest.len()].copy_from_slice(rest);

    let start = mix(MIXER, (bytes.len() as u64).to_le_bytes());
    let digest = words.iter().fold(start, |digest, word| mix(digest, *word));

    mix(digest, last)
}

/// Bytes that are being read, from the first that's left.
pub struct Input<'a>(pub &'a [u8]);

impl<'a> Input<'a> {
    /// The next bytes, as many as the array holds.
    fn array<const LENGTH: usize>(&mut self) -> Option<[u8; LENGTH]> {
        let (array, rest) = self.0.split_first_chunk()?;
        self.0 = rest;

        Some(*array)
    }

    /// The next bytes, this many.
    fn slice(&mut self, length: usize) -> Option<&'a [u8]> {
        let (slice, rest) = self.0.split_at_checked(length)?;
        self.0 = rest;

        Some(slice)
    }
}

/// A value that an index's file can hold.
pub trait Stored: Sized {
    /// Writes it after these bytes.
    fn store(&self, output: &mut Vec<u8>);

    /// Reads one, or gives `None` if the next bytes aren't one.
    fn load(input: &mut Input<'_>) -> Option<Self>;
}

impl Stored for u8 {
    fn store(&self, output: &mut Vec<u8>) {
        output.push(*self);
    }

    fn load(input: &mut Input<'_>) -> Option<Self> {
        input.array().map(Self::from_le_bytes)
    }
}

impl Stored for u32 {
    fn store(&self, output: &mut Vec<u8>) {
        output.extend(self.to_le_bytes());
    }

    fn load(input: &mut Input<'_>) -> Option<Self> {
        input.array().map(Self::from_le_bytes)
    }
}

impl Stored for u64 {
    fn store(&self, output: &mut Vec<u8>) {
        output.extend(self.to_le_bytes());
    }

    fn load(input: &mut Input<'_>) -> Option<Self> {
        input.array().map(Self::from_le_bytes)
    }
}

impl Stored for bool {
    fn store(&self, output: &mut Vec<u8>) {
        output.push(u8::from(*self));
    }

    fn load(input: &mut Input<'_>) -> Option<Self> {
        match u8::load(input)? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
}

impl Stored for [u8; 16] {
    fn store(&self, output: &mut Vec<u8>) {
        output.extend(self);
    }

    fn load(input: &mut Input<'_>) -> Option<Self> {
        input.array()
    }
}

impl Stored for DateTime<Utc> {
    fn store(&self, output: &mut Vec<u8>) {
        output.extend(self.timestamp_micros().to_le_bytes());
    }

    fn load(input: &mut Input<'_>) -> Option<Self> {
        Self::from_timestamp_micros(i64::from_le_bytes(input.array()?))
    }
}

impl Stored for String {
    fn store(&self, output: &mut Vec<u8>) {
        (self.len() as u64).store(output);
        output.extend(self.as_bytes());
    }

    fn load(input: &mut Input<'_>) -> Option<Self> {
        let length = usize::try_from(u64::load(input)?).ok()?;

        Self::from_utf8(input.slice(length)?.to_vec()).ok()
    }
}

impl<T: Stored> Stored for Option<T> {
    fn store(&self, output: &mut Vec<u8>) {
        self.is_some().store(output);

        if let Some(value) = self {
            value.store(output);
        }
    }

    fn load(input: &mut Input<'_>) -> Option<Self> {
        let value = if bool::load(input)? {
            Some(T::load(input)?)
        } else {
            None
        };

        Some(value)
    }
}

impl<First: Stored, Second: Stored> Stored for (First, Second) {
    fn store(&self, output: &mut Vec<u8>) {
        self.0.store(output);
        self.1.store(output);
    }

    fn load(input: &mut Input<'_>) -> Option<Self> {
        Some((First::load(input)?, Second::load(input)?))
    }
}

impl<T: Stored> Stored for Vec<T> {
    fn store(&self, output: &mut Vec<u8>) {
        (self.len() as u64).store(output);

        for item in self {
            item.store(output);
        }
    }

    fn load(input: &mut Input<'_>) -> Option<Self> {
        let length = usize::try_from(u64::load(input)?).ok()?;

        // No item takes less than a byte, so this can't ask for more memory than there is.
        let mut items = Self::with_capacity(length.min(input.0.len()));

        for _ in 0..length {
            items.push(T::load(input)?);
        }

        Some(items)
    }
}

impl<T: Ord + Stored> Stored for BTreeSet<T> {
    fn store(&self, output: &mut Vec<u8>) {
        (self.len() as u64).store(output);

        for item in self {
            item.store(output);
        }
    }

    fn load(input: &mut Input<'_>) -> Option<Self> {
        let items: Vec<T> = Stored::load(input)?;

        Some(items.into_iter().collect())
    }
}

impl<K: Ord + Stored, V: Stored> Stored for BTreeMap<K, V> {
    fn store(&self, output: &mut Vec<u8>) {
        (self.len() as u64).store(output);

        for (key, value) in self {
            key.store(output);
            value.store(output);
        }
    }

    fn load(input: &mut Input<'_>) -> Option<Self> {
        let items: Vec<(K, V)> = Stored::load(input)?;

        Some(items.into_iter().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::fmt::Debug;

    /// Checks that `value` comes back as it was, leaving what follows it, and that no part of
    /// it is taken for a whole one.
    fn check<T: Debug + PartialEq + Stored>(value: &T) {
        let mut output = Vec::new();
        value.store(&mut output);
        let length = output.len();
        output.push(7);

        let mut input = Input(&output);
        assert_eq!(T::load(&mut input).as_ref(), Some(value));
        assert_eq!(input.0, [7]);

        for end in 0..length {
            assert_eq!(T::load(&mut Input(&output[..end])), None, "{end}");
        }
    }

    #[test]
    fn load_gives_back_what_store_wrote() {
        let time = DateTime::from_timestamp_micros(-1_234_567).unwrap();
        let texts = ["caf\u{e9}", ""].map(str::to_owned);

        check(&7_u8);
        check(&u32::MAX);
        check(&(1_u64 << 40));
        check(&true);
        check(&[3_u8; 16]);
        check(&time);
        check(&texts[0]);
        check(&None::<String>);
        check(&Some((time, false)));
        check(&texts.to_vec());
        check(&BTreeSet::from(texts.clone()));
        check(&BTreeMap::from([(texts[0].clone(), 1_u32)]));
    }

    #[test]
    fn load_refuses_what_store_never_writes() {
        let too_long = u64::MAX.to_le_bytes();

        assert_eq!(bool::load(&mut Input(&[2])), None);
        assert_eq!(Vec::<u8>::load(&mut Input(&too_long)), None);
        assert_eq!(String::load(&mut Input(&too_long)), None);
        assert_eq!(
            String::load(&mut Input(b"\x01\0\0\0\0\0\0\0\xff")),
            None,
            "not UTF-8"
        );
        assert_eq!(DateTime::load(&mut Input(&[0x7f; 8])), None);
    }

    #[test]
    fn digest_differs_if_any_byte_does_or_the_length() {
        let bytes: Vec<u8> = (0..21).collect();
        let whole = digest(&bytes);

        for index in 0..bytes.len() {
            let mut changed = bytes.clone();

            for _ in 0..u8::MAX {
                changed[index] = changed[index].wrapping_add(1);
                assert_ne!(digest(&changed), whole, "{index}");
            }

            assert_ne!(digest(&bytes[..index]), whole, "{index}");
        }

        assert_ne!(digest(&[0; 8]), digest(&[0; 9]));
        assert_ne!(digest(&[]), digest(&[0]));
    }
}
