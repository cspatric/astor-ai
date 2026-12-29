use astor_protocol::painting::PaintRequest;
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::StoreResult;
use crate::domain::run::Phase;

/// The words are for the model, which has to tell the user.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PainterError {
    /// This picture cannot be painted, and why.
    #[error("{0}")]
    Refused(String),
    #[error("the program that paints is not running, so do not try again. Tell the user that you cannot paint now.")]
    Unreachable,
    #[error("the painting failed halfway. Do not try again by yourself: tell the user, and let them decide.")]
    Failed,
}

/// How it is going.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Painted {
    Phase(Phase),
    /// So many steps are done, each about as long as the others.
    Step {
        step: u32,
        steps: u32,
    },
}

pub type OnPainted<'a> = &'a mut (dyn FnMut(Painted) + Send);

/// Makes pictures. It is a large model too, and nothing else fits beside it.
#[async_trait]
pub trait Painter: Send + Sync {
    async fn is_answering(&self) -> bool;

    /// Gives a PNG, once all the memory that it took is free again, or `None`
    /// when it was told to stop.
    async fn paint(
        &self,
        request: &PaintRequest,
        cancel: &CancellationToken,
        on_painted: OnPainted<'_>,
    ) -> Result<Option<Vec<u8>>, PainterError>;
}

/// The pictures that the user sent along with a message, which are in no folder.
#[async_trait]
pub trait SentPictures: Send + Sync {
    /// As it is in its file, or `None` if there is none with this id.
    async fn picture(&self, id: Uuid) -> StoreResult<Option<Vec<u8>>>;
}
