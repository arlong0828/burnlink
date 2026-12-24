//! Integration tests against real MySQL and Redis. They are ignored by default because they
//! need disposable servers; run `scripts/test-integration.ps1`. Each test uses its own database.

use securelink_infrastructure::{
    Dependencies, MySqlPool,
    jobs::{JobError, JobKind, JobQueue},
    migrate, mysql_pool,
};
use sqlx::AssertSqlSafe;
use std::{collections::HashSet, path::Path, sync::Arc};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const FAR_FUTURE: &str = "2099-01-01";

struct TestDatabase {
    admin: MySqlPool,
    pool: MySqlPool,
    url: String,
    name: String,
}

impl TestDatabase {
    async fn create() -> Result<Self, Box<dyn std::error::Error>> {
        // Server URL without a database name, e.g. mysql://root:pw@127.0.0.1:3399
        let server = std::env::var("TEST_MYSQL_SERVER_URL")?;
        let admin = mysql_pool(&server, 1)?;
        let name = format!("securelink_test_{}", uuid::Uuid::new_v4().simple());
        sqlx::query(AssertSqlSafe(format!("CREATE DATABASE {name}")))
            .execute(&admin)
            .await?;
        let url = format!("{server}/{name}");
        let pool = mysql_pool(&url, 20)?;
        migrate(&pool, &migrations()).await?;
        Ok(Self {
            admin,
            pool,
            url,
            name,
        })
    }

    async fn drop(self) -> TestResult {
        self.pool.close().await;
        sqlx::query(AssertSqlSafe(format!("DROP DATABASE {}", self.name)))
            .execute(&self.admin)
            .await?;
        Ok(())
    }

    async fn insert_media(&self) -> Result<u64, sqlx::Error> {
        Ok(sqlx::query(
            "INSERT INTO media_files (resource_id, kind, size, expires_at) VALUES (?, 'image', 1, ?)",
        )
        .bind(uuid::Uuid::new_v4().as_bytes().to_vec())
        .bind(FAR_FUTURE)
        .execute(&self.pool)
        .await?
        .last_insert_id())
    }

    async fn insert_link(
        &self,
        media_id: u64,
        burn_after_seconds: Option<u8>,
        max_views: Option<u64>,
        view_count: u64,
    ) -> Result<u64, sqlx::Error> {
        let id = uuid::Uuid::new_v4();
        Ok(sqlx::query(
            "INSERT INTO share_links (resource_id, media_id, short_code, expires_at, \
             burn_after_seconds, max_views, view_count) VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(id.as_bytes().to_vec())
        .bind(media_id)
        .bind(&id.simple().to_string()[..22])
        .bind(FAR_FUTURE)
        .bind(burn_after_seconds)
        .bind(max_views)
        .bind(view_count)
        .execute(&self.pool)
        .await?
        .last_insert_id())
    }

    fn queue(&self, owner: &str, lease_seconds: u32, max_attempts: u32) -> JobQueue {
        JobQueue::new(
            self.pool.clone(),
            owner.to_owned(),
            lease_seconds,
            max_attempts,
        )
    }

    async fn job_status(&self, id: u64) -> Result<String, sqlx::Error> {
        sqlx::query_scalar("SELECT CAST(status AS CHAR) FROM media_jobs WHERE id = ?")
            .bind(id)
            .fetch_one(&self.pool)
            .await
    }

    async fn make_available(&self) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE media_jobs SET available_at = NOW(6) WHERE status = 'retry'")
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

fn migrations() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../migrations")
}

fn is_check_violation<T>(result: Result<T, sqlx::Error>) -> bool {
    matches!(result, Err(sqlx::Error::Database(error)) if error.is_check_violation())
}

#[tokio::test]
#[ignore = "requires TEST_MYSQL_SERVER_URL"]
async fn migrations_create_the_full_schema_and_are_repeatable() -> TestResult {
    let db = TestDatabase::create().await?;
    migrate(&db.pool, &migrations()).await?;
    let tables: Vec<String> = sqlx::query_scalar(
        "SELECT CAST(table_name AS CHAR) FROM information_schema.tables \
         WHERE table_schema = DATABASE() AND table_name <> '_sqlx_migrations'",
    )
    .fetch_all(&db.pool)
    .await?;
    let expected = [
        "admin_users",
        "anonymous_sessions",
        "audit_logs",
        "auth_sessions",
        "deletion_tombstones",
        "legal_holds",
        "management_tokens",
        "quota_gate",
        "media_files",
        "media_jobs",
        "media_variants",
        "quota_reservations",
        "reports",
        "security_events",
        "share_links",
        "upload_sessions",
        "view_sessions",
    ];
    assert_eq!(
        tables.iter().map(String::as_str).collect::<HashSet<_>>(),
        HashSet::from(expected)
    );
    db.drop().await
}

#[tokio::test]
#[ignore = "requires TEST_MYSQL_SERVER_URL"]
async fn sessions_use_utc() -> TestResult {
    let db = TestDatabase::create().await?;
    let zone: String = sqlx::query_scalar("SELECT CAST(@@session.time_zone AS CHAR)")
        .fetch_one(&db.pool)
        .await?;
    assert_eq!(zone, "+00:00");
    db.drop().await
}

#[tokio::test]
#[ignore = "requires TEST_MYSQL_SERVER_URL"]
async fn share_link_policy_is_enforced_by_the_database() -> TestResult {
    let db = TestDatabase::create().await?;
    let media = db.insert_media().await?;
    for seconds in [3, 5, 10, 15] {
        db.insert_link(media, Some(seconds), Some(1), 0).await?;
    }
    db.insert_link(media, None, None, 7).await?;
    for (burn, max_views, view_count) in [
        (Some(4), Some(1), 0),
        (Some(5), Some(2), 0),
        (Some(5), None, 0),
        (None, Some(0), 0),
        (None, Some(2), 3),
        // A viewed burn link without a deadline would never burn.
        (Some(5), Some(1), 1),
    ] {
        assert!(
            is_check_violation(db.insert_link(media, burn, max_views, view_count).await),
            "accepted {burn:?} {max_views:?} {view_count}"
        );
    }
    db.drop().await
}

#[tokio::test]
#[ignore = "requires TEST_MYSQL_SERVER_URL"]
async fn unreviewed_media_cannot_become_ready() -> TestResult {
    let db = TestDatabase::create().await?;
    let media = db.insert_media().await?;
    let publish = "UPDATE media_files SET status = 'ready' WHERE id = ?";
    for decision in ["pending", "review_required", "rejected", "error"] {
        sqlx::query("UPDATE media_files SET moderation_status = ? WHERE id = ?")
            .bind(decision)
            .bind(media)
            .execute(&db.pool)
            .await?;
        assert!(is_check_violation(
            sqlx::query(publish).bind(media).execute(&db.pool).await
        ));
    }
    sqlx::query("UPDATE media_files SET moderation_status = 'eligible' WHERE id = ?")
        .bind(media)
        .execute(&db.pool)
        .await?;
    sqlx::query(publish).bind(media).execute(&db.pool).await?;
    db.drop().await
}

#[tokio::test]
#[ignore = "requires TEST_MYSQL_SERVER_URL"]
async fn auth_sessions_cannot_span_scopes() -> TestResult {
    let db = TestDatabase::create().await?;
    let media = db.insert_media().await?;
    let link = db.insert_link(media, None, None, 0).await?;
    let insert = async |kind: &str, media_id: Option<u64>, link_id: Option<u64>| {
        sqlx::query(
            "INSERT INTO auth_sessions (token_hash, key_version, kind, media_id, link_id, \
             authorization_version, expires_at) VALUES (UNHEX(SHA2(UUID(), 256)), 1, ?, ?, ?, 1, ?)",
        )
        .bind(kind)
        .bind(media_id)
        .bind(link_id)
        .bind(FAR_FUTURE)
        .execute(&db.pool)
        .await
    };
    insert("management", Some(media), None).await?;
    for (kind, media_id, link_id) in [
        ("management", None, None),
        ("management", Some(media), Some(link)),
        ("admin", Some(media), None),
        ("password_grant", None, Some(link)),
    ] {
        assert!(is_check_violation(insert(kind, media_id, link_id).await));
    }
    db.drop().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires TEST_MYSQL_SERVER_URL"]
async fn concurrent_workers_never_claim_the_same_job() -> TestResult {
    let db = TestDatabase::create().await?;
    let media = db.insert_media().await?;
    let producer = db.queue("producer", 60, 5);
    for index in 0..40 {
        let key = format!("process:{index}");
        assert!(producer.enqueue(media, JobKind::Process, &key).await?);
        assert!(!producer.enqueue(media, JobKind::Process, &key).await?);
    }
    let mut workers = tokio::task::JoinSet::new();
    for index in 0..10 {
        let queue = Arc::new(db.queue(&format!("worker-{index}"), 60, 5));
        workers.spawn(async move {
            let mut claimed = Vec::new();
            for _ in 0..4 {
                if let Some(job) = queue.claim(JobKind::Process).await? {
                    claimed.push(job.id);
                }
            }
            Ok::<_, JobError>(claimed)
        });
    }
    let mut claimed = Vec::new();
    while let Some(result) = workers.join_next().await {
        claimed.extend(result??);
    }
    // Ten workers times four claims cover all jobs exactly once, without starvation.
    assert_eq!(claimed.len(), 40);
    assert_eq!(claimed.iter().collect::<HashSet<_>>().len(), 40);
    assert!(producer.claim(JobKind::Process).await?.is_none());
    db.drop().await
}

#[tokio::test]
#[ignore = "requires TEST_MYSQL_SERVER_URL"]
async fn a_worker_that_lost_its_lease_cannot_change_the_job() -> TestResult {
    let db = TestDatabase::create().await?;
    let media = db.insert_media().await?;
    // A zero-second lease expires immediately, like a crashed worker.
    let crashed = db.queue("crashed", 0, 5);
    let healthy = db.queue("healthy", 60, 5);
    crashed.enqueue(media, JobKind::Delete, "delete:1").await?;
    assert!(healthy.claim(JobKind::Process).await?.is_none());
    let old = crashed.claim(JobKind::Delete).await?.ok_or("no job")?;
    assert_eq!(healthy.recover_expired(100).await?, 1);
    // Backoff keeps it unavailable at first.
    assert!(healthy.claim(JobKind::Delete).await?.is_none());
    db.make_available().await?;
    let new = healthy.claim(JobKind::Delete).await?.ok_or("no job")?;
    assert_eq!((new.id, new.attempts), (old.id, 2));
    assert!(new.fence > old.fence);
    for result in [
        crashed.heartbeat(&old).await,
        crashed.complete(&old).await,
        crashed.fail(&old, "test_failure", true).await,
        // Same owner name but an old fence is rejected as well.
        healthy.complete(&old).await,
    ] {
        assert!(matches!(result, Err(JobError::StaleLease)));
    }
    healthy.heartbeat(&new).await?;
    assert_eq!(healthy.recover_expired(100).await?, 0);
    healthy.complete(&new).await?;
    assert_eq!(db.job_status(new.id).await?, "done");
    db.drop().await
}

#[tokio::test]
#[ignore = "requires TEST_MYSQL_SERVER_URL"]
async fn failed_jobs_stop_after_the_attempt_limit() -> TestResult {
    let db = TestDatabase::create().await?;
    let media = db.insert_media().await?;
    let queue = db.queue("worker", 60, 2);
    queue.enqueue(media, JobKind::Process, "limited").await?;
    queue.enqueue(media, JobKind::Delete, "permanent").await?;
    let first = queue.claim(JobKind::Process).await?.ok_or("no job")?;
    queue.fail(&first, "test_failure", true).await?;
    assert_eq!(db.job_status(first.id).await?, "retry");
    db.make_available().await?;
    let second = queue.claim(JobKind::Process).await?.ok_or("no job")?;
    queue.fail(&second, "test_failure", true).await?;
    assert_eq!(db.job_status(first.id).await?, "dead");
    let permanent = queue.claim(JobKind::Delete).await?.ok_or("no job")?;
    queue.fail(&permanent, "invalid_format", false).await?;
    assert_eq!(db.job_status(permanent.id).await?, "dead");
    // A job that keeps crashing its worker is also bounded.
    let crashing = db.queue("crashing", 0, 1);
    crashing.enqueue(media, JobKind::Reconcile, "crash").await?;
    let job = crashing.claim(JobKind::Reconcile).await?.ok_or("no job")?;
    crashing.recover_expired(100).await?;
    assert_eq!(db.job_status(job.id).await?, "dead");
    db.drop().await
}

#[tokio::test]
#[ignore = "requires TEST_MYSQL_SERVER_URL and TEST_REDIS_URL"]
async fn readiness_needs_both_dependencies() -> TestResult {
    let db = TestDatabase::create().await?;
    let redis = std::env::var("TEST_REDIS_URL")?;
    assert!(Dependencies::new(&db.url, &redis, 2)?.ready().await);
    assert!(
        !Dependencies::new(&db.url, "redis://127.0.0.1:1/", 2)?
            .ready()
            .await
    );
    assert!(
        !Dependencies::new("mysql://u:p@127.0.0.1:1/db", &redis, 2)?
            .ready()
            .await
    );
    db.drop().await
}
