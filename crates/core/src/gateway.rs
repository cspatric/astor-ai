//! One door to every model, whoever serves it.
//!
//! The rest of Astor asks for a model by its id and never learns which provider
//! is behind it. Adding a provider means implementing [`LanguageModel`] and
//! [`Models`] for it, and nothing else changes.

use std::sync::Arc;

use async_trait::async_trait;
use futures_util::future::join_all;
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use crate::{
    domain::model::{LoadedModel, Model},
    ports::{Completion, LanguageModel, ModelError, Models, OnWritten, Request, Urgency},
};

/// Somebody who serves models.
#[derive(Clone)]
pub struct Provider {
    /// Goes before the ids of its models, as in `anthropic/claude-opus-5-6`.
    pub id: &'static str,
    pub name: &'static str,
    /// Its models run somewhere else, so whatever they read leaves this computer.
    pub is_remote: bool,
    pub model: Arc<dyn LanguageModel>,
    pub models: Arc<dyn Models>,
}

/// How a provider is doing, for whoever has to choose.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProviderStatus {
    pub id: &'static str,
    pub name: &'static str,
    pub is_remote: bool,
    pub is_answering: bool,
    /// How many models it has for this.
    pub models: usize,
}

/// The first provider is home: its models go by their own ids, and work that
/// nobody asked for by name is done there.
pub struct ModelGateway {
    home: Provider,
    others: Vec<Provider>,
}

impl ModelGateway {
    pub fn new(home: Provider, others: Vec<Provider>) -> Self {
        Self { home, others }
    }

    pub fn providers(&self) -> impl Iterator<Item = &Provider> {
        std::iter::once(&self.home).chain(&self.others)
    }

    pub async fn status(&self) -> Vec<ProviderStatus> {
        let asked = self.providers().map(async |provider| {
            let models = provider.models.installed().await;
            ProviderStatus {
                id: provider.id,
                name: provider.name,
                is_remote: provider.is_remote,
                is_answering: models.is_ok(),
                models: models.map_or(0, |models| models.len()),
            }
        });
        join_all(asked).await
    }

    /// Who serves a model, and the id that they know it by.
    fn route<'a>(&self, id: &'a str) -> (&Provider, &'a str) {
        let named = self.others.iter().find_map(|provider| {
            let own = id.strip_prefix(provider.id)?.strip_prefix('/')?;
            Some((provider, own))
        });
        named.unwrap_or((&self.home, id))
    }

    /// The model as the rest of Astor knows it.
    fn sign(&self, provider: &Provider, model: Model) -> Model {
        let at_home = provider.id == self.home.id;
        Model {
            id: if at_home { model.id } else { format!("{}/{}", provider.id, model.id) },
            provider: provider.id.to_owned(),
            is_remote: provider.is_remote,
            ..model
        }
    }
}

#[async_trait]
impl LanguageModel for ModelGateway {
    async fn complete(
        &self,
        request: Request,
        cancel: &CancellationToken,
        on_written: OnWritten<'_>,
    ) -> Result<Completion, ModelError> {
        let (provider, own) = self.route(&request.model);
        // The user has not sent anything yet. The others are always ready, and one of
        // them may only be the way to somebody far away, who charges for reading.
        if request.urgency == Urgency::Soon && provider.id != self.home.id {
            return Ok(Completion::cancelled());
        }
        let request = Request { model: own.to_owned(), ..request };
        provider.model.complete(request, cancel, on_written).await
    }
}

#[async_trait]
impl Models for ModelGateway {
    /// The ones at home come first. A provider that does not answer takes away
    /// its own models and no others, unless there is nothing left.
    async fn installed(&self) -> Result<Vec<Model>, ModelError> {
        let asked = self.providers().map(async |provider| (provider, provider.models.installed().await));
        let (mut found, mut first_error) = (Vec::new(), None);
        for (provider, models) in join_all(asked).await {
            match models {
                Ok(models) => found.extend(models.into_iter().map(|model| self.sign(provider, model))),
                Err(error) => {
                    tracing::warn!(provider = provider.id, %error, "cannot list the models");
                    first_error.get_or_insert(error);
                }
            }
        }
        match first_error {
            Some(error) if found.is_empty() => Err(error),
            _ => Ok(found),
        }
    }

    /// Programs written for another service ask for its models by the bare id,
    /// so one that is not at home is looked for in the others.
    async fn find(&self, id: &str) -> Result<Model, ModelError> {
        let (provider, own) = self.route(id);
        let missing = match provider.models.find(own).await {
            Ok(model) => return Ok(self.sign(provider, model)),
            Err(error) => error,
        };
        if own == id && matches!(missing, ModelError::Missing(_)) {
            for provider in &self.others {
                if let Ok(model) = provider.models.find(id).await {
                    return Ok(self.sign(provider, model));
                }
            }
        }
        Err(missing)
    }

    /// Only the ones on this computer take up its memory.
    async fn loaded(&self) -> Result<Vec<LoadedModel>, ModelError> {
        self.home.models.loaded().await
    }

    async fn unload(&self, id: &str) -> Result<(), ModelError> {
        let (provider, own) = self.route(id);
        provider.models.unload(own).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::prompt::{Block, StopReason};

    /// Has some models, and answers with its own name.
    struct Fake(&'static str, &'static [&'static str]);

    #[async_trait]
    impl LanguageModel for Fake {
        async fn complete(
            &self,
            request: Request,
            _: &CancellationToken,
            _: OnWritten<'_>,
        ) -> Result<Completion, ModelError> {
            let blocks = vec![Block::text(format!("{} {}", self.0, request.model))];
            Ok(Completion { blocks, stop_reason: StopReason::EndTurn, ..Completion::cancelled() })
        }
    }

    #[async_trait]
    impl Models for Fake {
        async fn installed(&self) -> Result<Vec<Model>, ModelError> {
            if self.1.is_empty() {
                return Err(ModelError::Unreachable(self.0.to_owned()));
            }
            Ok(self.1.iter().map(|id| Model::named(id)).collect())
        }

        async fn find(&self, id: &str) -> Result<Model, ModelError> {
            let found = self.installed().await?.into_iter().find(|model| model.id == id);
            found.ok_or_else(|| ModelError::Missing(id.to_owned()))
        }

        async fn loaded(&self) -> Result<Vec<LoadedModel>, ModelError> {
            Ok(Vec::new())
        }

        async fn unload(&self, _: &str) -> Result<(), ModelError> {
            Ok(())
        }
    }

    fn provider(id: &'static str, is_remote: bool, models: &'static [&'static str]) -> Provider {
        let fake = Arc::new(Fake(id, models));
        Provider { id, name: id, is_remote, model: fake.clone(), models: fake }
    }

    fn gateway(at_home: &'static [&'static str]) -> ModelGateway {
        let others = vec![provider("anthropic", true, &["claude"]), provider("openai", true, &[])];
        ModelGateway::new(provider("ollama", false, at_home), others)
    }

    #[tokio::test]
    async fn a_model_is_served_by_whoever_has_it() {
        let gateway = gateway(&["qwen", "hf.co/someone/coder"]);
        let ask = async |id: &str| {
            let model = gateway.find(id).await.unwrap();
            let request = Request { model: model.id.clone(), ..Request::default() };
            let done = gateway.complete(request, &CancellationToken::new(), &mut |_| {}).await.unwrap();
            (model.id, model.provider, model.is_remote, done.blocks)
        };
        let expected = |id: &str, provider: &str, is_remote, said: &str| {
            (id.to_owned(), provider.to_owned(), is_remote, vec![Block::text(said)])
        };
        assert_eq!(ask("qwen").await, expected("qwen", "ollama", false, "ollama qwen"));
        assert_eq!(
            ask("hf.co/someone/coder").await,
            expected("hf.co/someone/coder", "ollama", false, "ollama hf.co/someone/coder")
        );
        let claude = expected("anthropic/claude", "anthropic", true, "anthropic claude");
        assert_eq!(ask("anthropic/claude").await, claude);
        assert_eq!(ask("claude").await, claude, "as programs written for that service ask for it");
        assert!(matches!(gateway.find("gpt").await, Err(ModelError::Missing(id)) if id == "gpt"));
        assert!(matches!(gateway.find("anthropic/qwen").await, Err(ModelError::Missing(_))));
    }

    #[tokio::test]
    async fn nobody_else_hears_of_a_message_before_it_is_sent() {
        let gateway = gateway(&["qwen"]);
        let ahead = async |model: &str| {
            let request = Request { model: model.to_owned(), urgency: Urgency::Soon, ..Request::default() };
            gateway.complete(request, &CancellationToken::new(), &mut |_| {}).await.unwrap().blocks
        };
        assert_eq!(ahead("qwen").await, [Block::text("ollama qwen")]);
        assert_eq!(ahead("anthropic/claude").await, []);
    }

    #[tokio::test]
    async fn one_provider_down_does_not_hide_the_others() {
        let ids = async |gateway: ModelGateway| {
            gateway.installed().await.map(|models| models.into_iter().map(|model| model.id).collect::<Vec<_>>())
        };
        assert_eq!(ids(gateway(&["qwen"])).await.unwrap(), ["qwen", "anthropic/claude"]);
        assert_eq!(ids(gateway(&[])).await.unwrap(), ["anthropic/claude"]);
        let alone = ModelGateway::new(provider("ollama", false, &[]), Vec::new());
        assert!(matches!(ids(alone).await, Err(ModelError::Unreachable(name)) if name == "ollama"));
        let status = gateway(&["qwen"]).status().await;
        let seen: Vec<_> = status.iter().map(|one| (one.id, one.is_answering, one.models)).collect();
        assert_eq!(seen, [("ollama", true, 1), ("anthropic", true, 1), ("openai", false, 0)]);
    }
}
