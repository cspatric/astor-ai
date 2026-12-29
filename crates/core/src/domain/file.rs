//! The files that the user sends along with a message. For now, pictures.

use jiff::Timestamp;
use serde::Serialize;
use uuid::Uuid;

use crate::domain::Problem;

/// Enough for a photo as cameras take them. The page sends much less than that.
pub const LARGEST: usize = 10 * 1024 * 1024;

/// A file as the user knows it, in the shape of the Messages API.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename = "file")]
pub struct File {
    pub id: Uuid,
    pub filename: String,
    pub mime_type: String,
    pub size_bytes: u64,
    pub created_at: Timestamp,
}

/// A file about to be kept. Who keeps it gives it an id and a date.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewFile {
    pub filename: String,
    pub kind: Picture,
    pub data: Vec<u8>,
}

/// What is in a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Contents {
    pub mime_type: String,
    pub data: Vec<u8>,
    /// What it shows, in words, once somebody has looked at it for the models that
    /// cannot see.
    pub description: Option<String>,
}

words! {
    /// The kinds of picture that every model with eyes can open.
    pub enum Picture {
        Png = "image/png",
        Jpeg = "image/jpeg",
    }
}

impl Picture {
    /// By how it begins, because a name can say anything.
    pub fn of(data: &[u8]) -> Option<Self> {
        if data.starts_with(b"\x89PNG\r\n\x1a\n") {
            Some(Self::Png)
        } else if data.starts_with(b"\xff\xd8\xff") {
            Some(Self::Jpeg)
        } else {
            None
        }
    }
}

impl NewFile {
    pub fn read(filename: &str, data: Vec<u8>) -> Result<Self, Problem> {
        const LONGEST_NAME: usize = 200;
        if data.len() > LARGEST {
            let max = LARGEST / (1024 * 1024);
            let problem = Problem::invalid("file_too_large", format!("A file can have up to {max} MB."));
            return Err(problem.with("max", max));
        }
        let Some(kind) = Picture::of(&data) else {
            return Err(Problem::invalid("not_a_picture", "Send a picture in PNG or JPEG."));
        };
        let filename = filename.chars().filter(|letter| !letter.is_control()).take(LONGEST_NAME).collect();
        Ok(Self { filename, kind, data })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_known_by_what_it_is_and_not_by_its_name() {
        let read = |name: &str, data: &[u8]| NewFile::read(name, data.to_vec()).map(|file| (file.filename, file.kind));
        assert_eq!(read("a\n.txt", b"\x89PNG\r\n\x1a\n..").unwrap(), ("a.txt".to_owned(), Picture::Png));
        assert_eq!(read("", b"\xff\xd8\xff\xe0").unwrap().1, Picture::Jpeg);
        for other in [&b"<svg onload='x'>"[..], b"", b"GIF89a", b"RIFF....WEBP"] {
            assert_eq!(read("a.png", other).unwrap_err().code, "not_a_picture");
        }
        assert_eq!(read("a.png", &vec![0; LARGEST + 1]).unwrap_err().code, "file_too_large");
    }
}
