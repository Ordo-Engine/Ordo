use sqlx::{Connection, PgConnection};
use std::future::Future;
use uuid::Uuid;

/// Runs a test on a database of its own, on the server that `ORDO_TEST_DATABASE_URL`
/// names. Without it the test is skipped.
pub async fn with_database<F: Future<Output = ()>>(test: impl FnOnce(String) -> F) {
    let Ok(server) = std::env::var("ORDO_TEST_DATABASE_URL") else {
        eprintln!("skipped: ORDO_TEST_DATABASE_URL is not set");
        return;
    };
    let name = format!("ordo_test_{}", Uuid::new_v4().simple());
    let mut admin = PgConnection::connect(&server).await.unwrap();
    sqlx::query(&format!("CREATE DATABASE {name}"))
        .execute(&mut admin)
        .await
        .unwrap();
    let mut url = url::Url::parse(&server).unwrap();
    url.set_path(&name);

    test(url.to_string()).await;

    sqlx::query(&format!("DROP DATABASE {name} WITH (FORCE)"))
        .execute(&mut admin)
        .await
        .unwrap();
}
