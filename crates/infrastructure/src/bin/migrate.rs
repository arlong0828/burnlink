//! One-shot schema migration. Runs with its own DDL account, never the API account.

use securelink_common::Secret;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let database_url = Secret::from_env("DATABASE_URL")?;
    let directory = std::env::args_os()
        .nth(1)
        .unwrap_or_else(|| "migrations".into());
    let pool = securelink_infrastructure::mysql_pool(database_url.expose(), 1)?;
    securelink_infrastructure::migrate(&pool, std::path::Path::new(&directory)).await?;
    pool.close().await;
    println!("Migrations applied.");
    Ok(())
}
