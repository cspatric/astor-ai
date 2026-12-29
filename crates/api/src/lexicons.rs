//! The languages that Astor knows the words of.

use std::{
    error::Error,
    fs,
    path::{Path, PathBuf},
};

use anyhow::Context as _;
use astor_core::domain::{
    guardrails::{Rulebook, Rulebooks},
    memory::Lexicon,
};

/// What tells apart the messages worth remembering from the others.
pub fn memory(folder: Option<&Path>) -> anyhow::Result<Vec<Lexicon>> {
    let mut lexicons = vec![Lexicon::english()];
    lexicons.extend(read(folder.map(Path::to_owned), Lexicon::parse)?);
    Ok(lexicons)
}

/// What helps to understand what is wrong with a text. The files are in a folder
/// inside of the other one.
pub fn guardrails(folder: Option<&Path>) -> anyhow::Result<Rulebooks> {
    let folder = folder.map(|folder| folder.join("guardrails")).filter(|folder| folder.is_dir());
    let mut books = vec![Rulebook::english()];
    books.extend(read(folder, Rulebook::parse)?);
    Ok(books.into())
}

/// Whatever is in this folder. A file with a mistake is a reason not to start:
/// nobody would notice what it fails to catch.
fn read<T, E>(folder: Option<PathBuf>, parse: fn(&str) -> Result<T, E>) -> anyhow::Result<Vec<T>>
where
    E: Error + Send + Sync + 'static,
{
    let Some(folder) = folder else { return Ok(Vec::new()) };
    let entries = fs::read_dir(&folder).with_context(|| format!("cannot open {}", folder.display()))?;
    let mut files = entries.map(|entry| Ok(entry?.path())).collect::<anyhow::Result<Vec<_>>>()?;
    files.retain(|file| file.extension().is_some_and(|extension| extension == "toml"));
    files.sort();
    let open = |file: PathBuf| {
        let read = || Ok::<_, anyhow::Error>(parse(&fs::read_to_string(&file)?)?);
        read().with_context(|| format!("cannot use {}", file.display()))
    };
    files.into_iter().map(open).collect()
}
