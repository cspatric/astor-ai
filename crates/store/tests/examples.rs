//! What the examples mean, kept from one day to the next.

use astor_core::ports::Examples as _;
use astor_store::testing::TestDatabase;

#[tokio::test]
async fn examples_are_kept_for_each_model_and_task() {
    let database = TestDatabase::new().await;
    let store = &database.store;
    let read = [("a page".to_owned(), vec![1.0, 0.0]), ("a joke".to_owned(), vec![0.0, 1.0])];
    store.keep("small", "sort", &read[..1]).await.unwrap();
    store.keep("small", "sort", &read).await.unwrap();
    assert_eq!(store.known("small", "sort").await.unwrap(), read.into());
    assert!(store.known("small", "find").await.unwrap().is_empty());
    assert!(store.known("another", "sort").await.unwrap().is_empty());
}
