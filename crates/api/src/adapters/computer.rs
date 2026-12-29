//! What this computer has left, from whoever can see it.

use astor_core::{
    domain::computer::{Computer, Memory},
    ports::Resources,
};
use async_trait::async_trait;

use super::Speech;

/// Containers see the memory of the whole computer, but not its graphics card,
/// which is with the voice.
pub struct ThisComputer {
    pub speech: Option<Speech>,
}

#[async_trait]
impl Resources for ThisComputer {
    async fn look(&self) -> Computer {
        let card = async { self.speech.as_ref()?.card().await };
        let (memory, card) = tokio::join!(memory(), card);
        Computer { memory, card }
    }
}

/// Only the memory, which is cheap to ask for, while looking at the card wakes it.
pub async fn memory() -> Option<Memory> {
    read(&tokio::fs::read_to_string("/proc/meminfo").await.ok()?)
}

fn read(info: &str) -> Option<Memory> {
    let bytes = |name: &str| {
        let line = info.lines().find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))?;
        line.trim().strip_suffix("kB")?.trim().parse::<u64>().ok().map(|kb| kb * 1024)
    };
    Some(Memory { total: bytes("MemTotal")?, available: bytes("MemAvailable")? })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_is_read_as_the_kernel_writes_it() {
        let info = "MemTotal:       32012468 kB\nMemFree:          882036 kB\nMemAvailable:   19230720 kB\n";
        let memory = Memory { total: 32_012_468 * 1024, available: 19_230_720 * 1024 };
        assert_eq!((read(info), read("MemTotal: many")), (Some(memory), None));
    }
}
