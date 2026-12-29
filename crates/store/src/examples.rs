use std::collections::HashMap;

use astor_core::ports::{Examples, StoreResult};
use async_trait::async_trait;

use crate::{SqlResult as _, Store};

#[async_trait]
impl Examples for Store {
    async fn known(&self, model: &str, task: &str) -> StoreResult<HashMap<String, Vec<f32>>> {
        let sql = "select text, vector from examples where model = $1 and task = $2";
        let rows: Vec<_> = sqlx::query_as(sql).bind(model).bind(task).fetch_all(&self.pool).await.or_failed()?;
        Ok(rows.into_iter().collect())
    }

    async fn keep(&self, model: &str, task: &str, read: &[(String, Vec<f32>)]) -> StoreResult<()> {
        let mut tx = self.pool.begin().await.or_failed()?;
        for (text, vector) in read {
            sqlx::query(
                "insert into examples (model, task, text, vector) values ($1, $2, $3, $4) on conflict do nothing",
            )
            .bind(model)
            .bind(task)
            .bind(text)
            .bind(vector)
            .execute(&mut *tx)
            .await
            .or_failed()?;
        }
        tx.commit().await.or_failed()
    }
}
