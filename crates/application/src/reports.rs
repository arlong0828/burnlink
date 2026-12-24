use crate::{Anonymous, AppError, Application, tokens::is_share_code};
use securelink_infrastructure::{
    audit::{self, Severity},
    moderation,
    rate_limit::{self, RateLimit},
};
use sqlx::Row;
use uuid::Uuid;

const HOUR: u32 = 3600;
const REPORTS_PER_CLIENT_PER_HOUR: u32 = 30;
const MAX_DESCRIPTION_CHARS: usize = 2000;
/// Severe harm: access is withdrawn first and checked afterwards.
const URGENT: [&str; 2] = ["nonconsensual", "child_safety"];

pub struct NewReport<'a> {
    pub code: &'a str,
    pub category: &'a str,
    pub description: &'a str,
}

impl Application {
    /// Returns a receipt. It is the same kind of answer whether or not the link exists.
    pub async fn submit_report(
        &self,
        anonymous: Anonymous,
        client: &str,
        report: &NewReport<'_>,
        request_id: &str,
    ) -> Result<Uuid, AppError> {
        let redis = self.dependencies.redis();
        let per_session = self.settings.reports_per_session_per_hour;
        for (scope, subject, limit) in [
            ("report", anonymous.id.to_string(), per_session),
            (
                "report-client",
                client.to_owned(),
                REPORTS_PER_CLIENT_PER_HOUR,
            ),
        ] {
            match rate_limit::hit(redis, scope, &subject, limit, HOUR).await {
                Ok(RateLimit::Allowed) => {}
                Ok(RateLimit::Limited(seconds)) => return Err(AppError::RateLimited(seconds)),
                Err(_) => return Err(AppError::Unavailable),
            }
        }
        let description = report.description.trim();
        if description.is_empty()
            || description.chars().count() > MAX_DESCRIPTION_CHARS
            || description
                .chars()
                .any(|c| c.is_control() && c != '\n' && c != '\r')
        {
            return Err(AppError::Invalid("invalid_description"));
        }
        let receipt = Uuid::new_v4();
        let link = if is_share_code(report.code) {
            // Finished links count too: the content may still exist.
            sqlx::query("SELECT id, media_id FROM share_links WHERE short_code = ?")
                .bind(report.code)
                .fetch_optional(self.pool())
                .await?
        } else {
            None
        };
        let Some(link) = link else {
            tracing::info!(event = "report_without_link", request_id);
            return Ok(receipt);
        };
        let media: u64 = link.try_get("media_id")?;
        let urgent = URGENT.contains(&report.category);

        let mut transaction = self.pool().begin().await?;
        let restricted =
            urgent && moderation::restrict_pending_review(&mut transaction, media).await?;
        sqlx::query(
            "INSERT INTO reports (resource_id, link_id, media_id, category, description) VALUES (?, ?, ?, ?, ?)",
        )
        .bind(receipt.as_bytes().to_vec())
        .bind(link.try_get::<u64, _>("id")?)
        .bind(media)
        .bind(report.category)
        .bind(description)
        .execute(&mut *transaction)
        .await?;
        audit::security_event(
            &mut *transaction,
            "report_received",
            if urgent { Severity::Critical } else { Severity::Info },
            request_id,
            serde_json::json!({ "report": receipt, "category": report.category, "access_withdrawn": restricted })
                .to_string(),
        )
        .await?;
        transaction.commit().await?;
        if urgent {
            tracing::error!(event = "urgent_report", request_id, restricted);
        }
        Ok(receipt)
    }
}
