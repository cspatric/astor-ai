use astor_core::{
    domain::settings::Settings,
    ports::{SettingsStore, StoreResult},
};
use async_trait::async_trait;
use sqlx::types::Json;

use crate::{SqlResult as _, Store, memories, messages::storable, passages};

#[async_trait]
impl SettingsStore for Store {
    async fn load(&self) -> StoreResult<Settings> {
        let saved: Option<Json<Settings>> =
            sqlx::query_scalar("select data from settings").fetch_optional(&self.pool).await.or_failed()?;
        Ok(saved.map_or_else(Settings::default, |json| json.0))
    }

    async fn save(&self, settings: &Settings) -> StoreResult<()> {
        let mut tx = self.pool.begin().await.or_failed()?;
        sqlx::query("insert into settings (data) values ($1) on conflict (id) do update set data = excluded.data")
            .bind(storable(settings)?)
            .execute(&mut *tx)
            .await
            .or_failed()?;
        if !settings.recall_conversations {
            passages::drop_all(&mut tx).await?;
        }
        if !settings.learn_about_me {
            memories::stop_learning(&mut tx).await?;
        }
        tx.commit().await.or_failed()
    }
}
