use crate::{ears::RATE, samples::from_bytes};

/// The sound in a mono 16-bit WAV at the rate that is understood here.
pub fn read_wav(file: &[u8]) -> Option<Vec<f32>> {
    let mut rest = file.strip_prefix(b"RIFF")?.get(4..)?.strip_prefix(b"WAVE")?;
    let mut right_format = false;
    while let Some((head, body)) = rest.split_first_chunk::<8>() {
        let size = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as usize;
        let content = &body[..size.min(body.len())];
        match &head[..4] {
            b"fmt " => {
                let field = |at: usize| content.get(at..at + 2).map(|pair| u16::from_le_bytes([pair[0], pair[1]]));
                let rate = u32::from(field(4)?) | u32::from(field(6)?) << 16;
                right_format = (field(0)?, field(2)?, field(14)?) == (1, 1, 16) && rate as usize == RATE;
            }
            b"data" => return right_format.then(|| from_bytes(content).collect()),
            _ => {}
        }
        rest = body.get(size + size % 2..)?;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav(channels: u16, rate: u32, samples: &[i16]) -> Vec<u8> {
        let data: Vec<u8> = samples.iter().flat_map(|sample| sample.to_le_bytes()).collect();
        let size = u32::try_from(data.len()).unwrap();
        let mut file = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0".to_vec();
        file.extend(channels.to_le_bytes());
        file.extend(rate.to_le_bytes());
        file.extend((rate * 2).to_le_bytes());
        file.extend(b"\x02\0\x10\0LIST\x03\0\0\0abc\0data");
        file.extend(size.to_le_bytes());
        file.extend(data);
        file
    }

    #[test]
    fn only_the_expected_kind_of_wav_is_read() {
        assert_eq!(read_wav(&wav(1, 16_000, &[0, 16_384, -32_768])).unwrap(), [0.0, 0.5, -1.0]);
        assert_eq!(read_wav(&wav(2, 16_000, &[0, 0])), None);
        assert_eq!(read_wav(&wav(1, 48_000, &[0, 0])), None);
        assert_eq!(read_wav(b"RIFF"), None);
        assert_eq!(read_wav(b"\x1aE\xdf\xa3 webm"), None);
        let whole = wav(1, 16_000, &[1; 100]);
        for cut in 0..whole.len() {
            read_wav(&whole[..cut]);
        }
    }
}
