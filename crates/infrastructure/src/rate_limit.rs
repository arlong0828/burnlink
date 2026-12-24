use redis::aio::ConnectionManager;

#[derive(Debug, PartialEq, Eq)]
pub enum RateLimit {
    Allowed,
    /// Seconds until the current window ends.
    Limited(u32),
}

/// Fixed window counter. Errors must be treated as a refusal by the caller.
pub async fn hit(
    redis: &ConnectionManager,
    scope: &str,
    subject: &str,
    limit: u32,
    window_seconds: u32,
) -> Result<RateLimit, redis::RedisError> {
    let mut connection = redis.clone();
    // Atomic, so a crash between INCR and EXPIRE cannot block a subject forever.
    let (count, ttl): (u32, i64) = redis::cmd("EVAL")
        .arg(
            "local n = redis.call('INCR', KEYS[1]) \
             if n == 1 then redis.call('EXPIRE', KEYS[1], ARGV[1]) end \
             return {n, redis.call('TTL', KEYS[1])}",
        )
        .arg(1)
        .arg(format!("securelink:rate:{scope}:{subject}"))
        .arg(window_seconds)
        .query_async(&mut connection)
        .await?;
    Ok(if count <= limit {
        RateLimit::Allowed
    } else {
        RateLimit::Limited(u32::try_from(ttl).unwrap_or(1).max(1))
    })
}

/// Returns true only for the first caller within `ttl_seconds`.
pub async fn claim_once(
    redis: &ConnectionManager,
    scope: &str,
    subject: &str,
    ttl_seconds: u32,
) -> Result<bool, redis::RedisError> {
    let mut connection = redis.clone();
    let reply: Option<String> = redis::cmd("SET")
        .arg(format!("securelink:once:{scope}:{subject}"))
        .arg(1)
        .arg("NX")
        .arg("EX")
        .arg(ttl_seconds)
        .query_async(&mut connection)
        .await?;
    Ok(reply.is_some())
}

/// Consumes a marker set by [`claim_once`]. Returns true for exactly one caller.
pub async fn take(
    redis: &ConnectionManager,
    scope: &str,
    subject: &str,
) -> Result<bool, redis::RedisError> {
    let mut connection = redis.clone();
    let removed: u32 = redis::cmd("DEL")
        .arg(format!("securelink:once:{scope}:{subject}"))
        .query_async(&mut connection)
        .await?;
    Ok(removed == 1)
}
