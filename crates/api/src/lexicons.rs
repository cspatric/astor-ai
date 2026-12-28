//! The languages in which Astor can learn about its user.

use std::{fs, path::Path};

use anyhow::Context as _;
use astor_core::domain::memory::Lexicon;

/// English, and whatever else is in this folder. A file with a mistake is a
/// reason not to start: nobody would notice what it fails to catch.
pub fn load(folder: Option<&Path>) -> anyhow::Result<Vec<Lexicon>> {
    let mut lexicons = vec![Lexicon::english()];
    let Some(folder) = folder else { return Ok(lexicons) };
    let entries = fs::read_dir(folder).with_context(|| format!("cannot open {}", folder.display()))?;
    let mut files = entries.map(|entry| Ok(entry?.path())).collect::<anyhow::Result<Vec<_>>>()?;
    files.retain(|file| file.extension().is_some_and(|extension| extension == "toml"));
    files.sort();
    for file in files {
        let read = || Ok::<_, anyhow::Error>(Lexicon::parse(&fs::read_to_string(&file)?)?);
        lexicons.push(read().with_context(|| format!("cannot use {}", file.display()))?);
    }
    Ok(lexicons)
}
