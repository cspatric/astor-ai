//! Text files as they are on disk: encoding, BOM, and line endings survive an edit.

use std::{
    borrow::Cow,
    fs::{self, OpenOptions},
    io::{self, Read as _},
    os::unix::fs::OpenOptionsExt as _,
    path::Path,
};

use nix::fcntl::OFlag;

use crate::error::ToolError;

pub const MAX_TEXT_BYTES: u64 = 5 * 1024 * 1024;
const BOM: &str = "\u{feff}";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Encoding {
    Utf8,
    Utf8Bom,
    /// Common in spreadsheets and legacy files saved on Windows.
    Windows1252,
}

/// Decoded content, always with `\n` line endings in memory.
#[derive(Debug, Clone)]
pub struct TextFile {
    pub text: String,
    encoding: Encoding,
    crlf: bool,
}

impl TextFile {
    pub fn empty() -> Self {
        Self { text: String::new(), encoding: Encoding::Utf8, crlf: false }
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ToolError> {
        if bytes.contains(&0) {
            return Err(ToolError::new(format!("This is a binary file ({} bytes), not text.", bytes.len())));
        }
        let (encoding, text) = match std::str::from_utf8(bytes) {
            Ok(text) => match text.strip_prefix(BOM) {
                Some(text) => (Encoding::Utf8Bom, Cow::Borrowed(text)),
                None => (Encoding::Utf8, Cow::Borrowed(text)),
            },
            Err(_) => (Encoding::Windows1252, encoding_rs::WINDOWS_1252.decode_without_bom_handling(bytes).0),
        };
        let crlf = text.contains("\r\n");
        let text = if crlf { text.replace("\r\n", "\n") } else { text.into_owned() };
        Ok(Self { text, encoding, crlf })
    }

    /// Encodes new text the way the original file was stored.
    pub fn encode(&self, text: &str) -> Vec<u8> {
        let text = text.replace("\r\n", "\n");
        let text = if self.crlf { text.replace('\n', "\r\n") } else { text };
        match self.encoding {
            Encoding::Utf8 => text.into_bytes(),
            Encoding::Utf8Bom => [BOM, &text].concat().into_bytes(),
            Encoding::Windows1252 => {
                let (bytes, _, unmappable) = encoding_rs::WINDOWS_1252.encode(&text);
                if unmappable { text.into_bytes() } else { bytes.into_owned() }
            }
        }
    }
}

pub fn read_bytes(path: &Path) -> Result<Vec<u8>, ToolError> {
    let bytes = read_start(path, MAX_TEXT_BYTES + 1)?;
    if bytes.len() as u64 > MAX_TEXT_BYTES {
        return Err(ToolError::new(format!(
            "The file is too large ({} MB). Use run_command with head, tail, or sed to look at part of it.",
            fs::metadata(path)?.len() / 1024 / 1024
        )));
    }
    Ok(bytes)
}

/// Reads at most `limit` bytes of a regular file. Others are refused without
/// waiting: a pipe can hold the reader for good, and a device may never end.
pub fn read_start(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let file = OpenOptions::new().read(true).custom_flags(OFlag::O_NONBLOCK.bits()).open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    let mut bytes = Vec::new();
    file.take(limit).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// The start of a text file, without a letter cut in half at the end.
pub fn start_of_text(path: &Path, limit: u64) -> Result<String, ToolError> {
    let mut bytes = read_start(path, limit)?;
    if let Err(error) = std::str::from_utf8(&bytes)
        && error.error_len().is_none()
    {
        bytes.truncate(error.valid_up_to());
    }
    TextFile::decode(&bytes).map(|file| file.text)
}

/// At most `max` bytes, without cutting a letter in half.
pub fn truncate(text: &str, max: usize) -> &str {
    let mut end = max.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_crlf_bom_and_legacy_encoding() {
        let crlf = TextFile::decode(b"a\r\nb\r\n").unwrap();
        assert_eq!(crlf.text, "a\nb\n");
        assert_eq!(crlf.encode("a\nc\n"), b"a\r\nc\r\n");

        let bom = TextFile::decode(b"\xEF\xBB\xBFcaf\xC3\xA9").unwrap();
        assert_eq!(bom.text, "café");
        assert_eq!(bom.encode("café!"), b"\xEF\xBB\xBFcaf\xC3\xA9!");

        let latin = TextFile::decode(b"fa\xE7ade").unwrap();
        assert_eq!(latin.text, "façade");
        assert_eq!(latin.encode("façades"), b"fa\xE7ades");
        assert_eq!(latin.encode("façade 🌼"), "façade 🌼".as_bytes());
    }

    #[test]
    fn bytes_that_make_no_sense_survive() {
        for bytes in [&b"a\xFF\xFEb"[..], b"\xEF\xBB\xBFa\xFF\xFEb", b"\x81\x8D\x9D"] {
            let file = TextFile::decode(bytes).unwrap();
            assert_eq!(file.encode(&file.text), bytes);
        }
    }

    #[test]
    fn refuses_binary() {
        assert!(TextFile::decode(b"\x7fELF\0\0").is_err());
    }
}
