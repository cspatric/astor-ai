//! Sound travels as 16-bit samples, and models work with numbers from -1 to 1.

use bytes::Bytes;

#[allow(clippy::cast_possible_truncation, reason = "clamped to what fits")]
pub fn to_bytes(sound: &[f32]) -> Bytes {
    let bits = |sample: &f32| (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16;
    sound.iter().flat_map(|sample| bits(sample).to_le_bytes()).collect()
}

pub fn from_bytes(samples: &[u8]) -> impl Iterator<Item = f32> {
    let (pairs, _) = samples.as_chunks();
    pairs.iter().map(|pair| f32::from(i16::from_le_bytes(*pair)) / 32768.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_survive_the_trip() {
        let bytes = to_bytes(&[0.0, 0.5, -0.5, 7.0]);
        let back: Vec<f32> = from_bytes(&bytes).collect();
        for (back, sent) in back.iter().zip([0.0, 0.5, -0.5, 1.0]) {
            assert!((back - sent).abs() < 0.001);
        }
        assert_eq!(from_bytes(&[1]).count(), 0);
    }
}
