//! A small engine that runs on the processor, for models in the Phonon format. A
//! model speaks a single language.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::ensure;
use ptts::{
    checkpoint::{Checkpoint, ResolveOptions},
    preprocess::Lang,
    synth::{DeviceKind, Quant, SpeechOptions, Synth},
};

use super::{Engine, Line, RATE};
use crate::{language::Language, lazy::Lazy, samples::to_bytes};

pub struct Phonon(Lazy<Synth>);

impl Phonon {
    pub fn new(folder: &Path, language: &dyn Language) -> anyhow::Result<Self> {
        ensure!(folder.join("config.json").is_file(), "there is no config.json");
        let (folder, language) = (folder.to_owned(), language.code().parse()?);
        Ok(Self(Lazy::new(move || load(&folder, language))))
    }
}

impl Engine for Phonon {
    fn say(&self, line: &Line<'_>, play: &mut dyn FnMut(&[u8]) -> bool) -> anyhow::Result<()> {
        for piece in self.0.get()?.stream_with(line.text, &SpeechOptions::default().voice(line.voice))? {
            if !play(&to_bytes(&piece?)) {
                break;
            }
        }
        Ok(())
    }

    fn rest(&self, idle: Duration) {
        self.0.rest(idle);
    }

    fn is_loaded(&self) -> bool {
        self.0.is_here()
    }
}

fn load(folder: &PathBuf, language: Lang) -> anyhow::Result<Synth> {
    let options = ResolveOptions { quant: Quant::Q80, weights: None };
    let checkpoint = Checkpoint::resolve(folder, options)?;
    let mut synth = checkpoint.builder(language).device(DeviceKind::Cpu).build()?;
    checkpoint.register_voices(&mut synth);
    ensure!(synth.sample_rate() == RATE, "unexpected sample rate in {}", folder.display());
    Ok(synth)
}
