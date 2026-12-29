//! Room on the graphics card for a voice, which a model may have taken.

use crate::{
    domain::model::LoadedModel,
    ports::{ModelError, Models, Resources},
};

/// Sends away a model that has all of the card. It comes back with the next
/// question, in a few seconds. One that is still writing leaves when it is done.
pub async fn make(models: &dyn Models, resources: &dyn Resources) -> Result<(), ModelError> {
    let mut loaded = models.loaded().await?;
    // Looking at the card wakes it up, and is not worth it without one of these.
    loaded.retain(LoadedModel::is_on_the_card);
    if loaded.is_empty() {
        return Ok(());
    }
    let Some(card) = resources.look().await.card else { return Ok(()) };
    for model in loaded.iter().filter(|model| card.is_taken_by(model)) {
        models.unload(&model.name).await?;
    }
    Ok(())
}
