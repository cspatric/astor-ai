//! The graphics card, as its driver sees it.

use nvml_wrapper::Nvml;
use serde::Serialize;

/// Its name where there are no files to develop with, as in a container.
const DRIVER: &str = "libnvidia-ml.so.1";

#[derive(Debug, Serialize)]
pub struct Card {
    name: String,
    /// Bytes.
    total: u64,
    free: u64,
    /// How busy it is, out of 100.
    load: u32,
    /// Whether a lifelike voice is there.
    voice: bool,
}

impl Card {
    /// How it is right now. The driver is let go right after, as a card that
    /// somebody holds never sleeps.
    pub fn look(voice: bool) -> anyhow::Result<Self> {
        let driver = Nvml::builder().lib_path(DRIVER.as_ref()).init()?;
        let card = driver.device_by_index(0)?;
        let memory = card.memory_info()?;
        let load = card.utilization_rates()?.gpu;
        Ok(Self { name: card.name()?, total: memory.total, free: memory.free, load, voice })
    }
}
