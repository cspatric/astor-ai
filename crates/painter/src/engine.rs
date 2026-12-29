//! The program that paints, stable-diffusion.cpp. It is started for each picture
//! and ends with it, because nothing else gives back all the memory that it
//! takes, on the graphics card and outside of it, nor stops at once.

use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::LazyLock,
    time::Duration,
};

use anyhow::{Context as _, anyhow, ensure};
use astor_protocol::painting::{Canvas, PaintRequest};
use regex::Regex;
use tokio::{
    fs,
    io::{AsyncRead, AsyncReadExt as _},
    process::Command,
    time::sleep,
};

use crate::canvas::{self, Original};

const ENCODER: &str = "encoder.gguf";
const VISION: &str = "encoder-vision.gguf";
const VAE: &str = "vae.safetensors";

/// With what it learned from a larger model, it needs no more than these.
const STEPS: u32 = 4;
/// Minutes are normal. This is for a card that stopped working.
const TIME_TO_PAINT: Duration = Duration::from_mins(20);

pub struct Engine {
    /// Its libraries are next to it.
    program: PathBuf,
    models: PathBuf,
}

/// What to paint, once it is known to be possible.
pub struct Order {
    prompt: String,
    size: (u32, u32),
    /// The file of the picture to change.
    original: Option<Vec<u8>>,
}

impl Order {
    /// Or what is wrong with the picture to change.
    pub fn new(request: PaintRequest) -> Result<Self, &'static str> {
        let (size, original) = match request.canvas {
            Canvas::Blank(shape) => (canvas::size(shape), None),
            Canvas::Picture(file) => {
                let Original { png, size } = Original::read(&file)?;
                (size, Some(png))
            }
        };
        // Between those, the program takes orders, such as which files to use.
        let prompt = request.prompt.replace(['<', '>'], " ");
        Ok(Self { prompt, size, original })
    }

    /// What this kind of picture is painted by, and what makes it quick.
    const fn model(&self) -> (&'static str, &'static str) {
        if self.original.is_some() { ("edit.gguf", "edit-in-4-steps") } else { ("create.gguf", "create-in-4-steps") }
    }
}

impl Engine {
    pub fn new(program: PathBuf, models: PathBuf) -> Self {
        Self { program, models }
    }

    /// The first file that is missing, if any is.
    pub fn missing(&self, canvas: &Canvas) -> Option<&'static str> {
        let files: &[&str] = match canvas {
            Canvas::Blank(_) => &["create.gguf", "create-in-4-steps.safetensors", ENCODER, VAE],
            Canvas::Picture(_) => &["edit.gguf", "edit-in-4-steps.safetensors", ENCODER, VISION, VAE],
        };
        files.iter().copied().find(|file| !self.models.join(file).is_file())
    }

    /// Paints until it is done or `unwanted`. By the time that this returns, all
    /// the memory is free.
    pub async fn paint(
        &self,
        order: &Order,
        unwanted: impl Future<Output = ()>,
        mut on_step: impl FnMut(u32, u32),
    ) -> anyhow::Result<Option<Vec<u8>>> {
        let folder = tempfile::tempdir()?;
        let painted = folder.path().join("painted.png");
        let mut process = self.command(order, folder.path(), &painted).await?.spawn().context("cannot run it")?;
        let printed = process.stdout.take().context("it has no output")?;
        on_step(0, STEPS);
        let work = async {
            follow(printed, |step| on_step(step, STEPS)).await?;
            anyhow::Ok(process.wait().await?)
        };
        let stopped = tokio::select! {
            status = work => {
                let status = status?;
                ensure!(status.success(), "it stopped, {status}");
                return Ok(Some(fs::read(painted).await.context("it left no picture")?));
            }
            () = unwanted => Ok(None),
            () = sleep(TIME_TO_PAINT) => Err(anyhow!("it takes too long")),
        };
        process.kill().await?;
        stopped
    }

    async fn command(&self, order: &Order, folder: &Path, painted: &Path) -> anyhow::Result<Command> {
        let (model, quick) = order.model();
        let file = |name: &str| self.models.join(name);
        // Not as an argument, which everybody on the computer can read.
        let prompt = folder.join("prompt.txt");
        fs::write(&prompt, format!("{} <lora:{quick}:1>", order.prompt)).await?;
        let mut command = Command::new(&self.program);
        command.arg("--diffusion-model").arg(file(model)).arg("--llm").arg(file(ENCODER)).arg("--vae").arg(file(VAE));
        command.arg("--lora-model-dir").arg(&self.models).arg("--prompt-file").arg(prompt).arg("-o").arg(painted);
        command.args(["-W", &order.size.0.to_string(), "-H", &order.size.1.to_string(), "--steps", &STEPS.to_string()]);
        command.args(["--cfg-scale", "1", "--sampling-method", "euler", "--flow-shift", "3", "--seed", "-1"]);
        // A part at a time goes from the disk to the card, which has no room for all.
        command.args(["--params-backend", "disk", "--vae-tiling", "--vae-tile-size", "512"]);
        // What was asked for is nobody's business but the user's.
        command.arg("--disable-image-metadata");
        if let Some(original) = &order.original {
            let path = folder.join("original.png");
            fs::write(&path, original).await?;
            command.arg("--ref-image").arg(path).arg("--llm_vision").arg(file(VISION));
            command.args(["--model-args", "qwen_image_zero_cond_t=true"]);
        }
        command.stdin(Stdio::null()).stdout(Stdio::piped()).kill_on_drop(true);
        Ok(command)
    }
}

/// Reads what the program prints to its end, and tells each step.
async fn follow(mut printed: impl AsyncRead + Unpin, mut on_step: impl FnMut(u32)) -> std::io::Result<()> {
    let (mut text, mut piece, mut last) = (String::new(), [0; 4096], 0);
    loop {
        let read = printed.read(&mut piece).await?;
        if read == 0 {
            return Ok(());
        }
        text.push_str(&String::from_utf8_lossy(&piece[..read]));
        let step = steps(&text);
        if step > last {
            last = step;
            on_step(step);
        }
    }
}

/// How many steps are done, by the bar that the program draws: `2/4 - 16.30s/it`.
/// Others like it come before and after, for what it loads and how it finishes.
fn steps(printed: &str) -> u32 {
    static STEP: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(\d+)/(\d+) - +[\d.]+(?:s/it|it/s)").expect("valid pattern"));
    let Some((_, sampling)) = printed.split_once("sampling started") else { return 0 };
    let done = STEP.captures_iter(sampling).filter(|bar| bar[2] == *STEPS.to_string());
    done.filter_map(|bar| bar[1].parse().ok()).max().unwrap_or(0)
}
