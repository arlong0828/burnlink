//! ClamAV over its TCP protocol. Anything but an explicit clean result from a scanner with
//! recent signatures counts as not passed. It detects malware, not illegal content.

use std::{
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

const CHUNK_BYTES: usize = 64 * 1024;
const REPLY_MAX_BYTES: u64 = 1024;
const READY_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Clean,
    Infected,
    /// The scanner's own limits prevented a complete scan.
    Incomplete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanError {
    Unavailable,
    StaleSignatures,
}

pub struct Scanner {
    address: String,
    max_signature_age: Duration,
    timeout: Duration,
}

impl Scanner {
    pub fn new(address: String, max_signature_age: Duration, timeout: Duration) -> Self {
        Self {
            address,
            max_signature_age,
            timeout,
        }
    }

    pub async fn scan(&self, path: &Path) -> Result<Verdict, ScanError> {
        tokio::time::timeout(self.timeout, async {
            self.require_recent_signatures().await?;
            let reply = self
                .stream(path)
                .await
                .map_err(|_| ScanError::Unavailable)?;
            verdict(&reply)
        })
        .await
        .unwrap_or(Err(ScanError::Unavailable))
    }

    /// Whether a scan could succeed now. Asked before taking a job, so an outage delays
    /// uploads instead of using up their attempts.
    pub async fn ready(&self) -> Result<(), ScanError> {
        tokio::time::timeout(READY_TIMEOUT, self.require_recent_signatures())
            .await
            .unwrap_or(Err(ScanError::Unavailable))
    }

    async fn require_recent_signatures(&self) -> Result<(), ScanError> {
        let reply = async {
            let mut connection = TcpStream::connect(&self.address).await?;
            connection.write_all(b"zVERSION\0").await?;
            read_reply(connection).await
        }
        .await
        .map_err(|_| ScanError::Unavailable)?;
        let published = signature_time(&reply).ok_or(ScanError::Unavailable)?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| ScanError::Unavailable)?;
        if now.saturating_sub(published) <= self.max_signature_age {
            Ok(())
        } else {
            Err(ScanError::StaleSignatures)
        }
    }

    async fn stream(&self, path: &Path) -> std::io::Result<String> {
        let mut file = tokio::fs::File::open(path).await?;
        let mut connection = TcpStream::connect(&self.address).await?;
        connection.write_all(b"zINSTREAM\0").await?;
        let mut buffer = vec![0; CHUNK_BYTES];
        loop {
            let read = file.read(&mut buffer).await?;
            // A zero length also ends the stream in the protocol.
            let length = u32::try_from(read).map_err(std::io::Error::other)?;
            connection.write_all(&length.to_be_bytes()).await?;
            if read == 0 {
                break;
            }
            connection.write_all(&buffer[..read]).await?;
        }
        read_reply(connection).await
    }
}

async fn read_reply(connection: TcpStream) -> std::io::Result<String> {
    let mut reply = String::new();
    connection
        .take(REPLY_MAX_BYTES)
        .read_to_string(&mut reply)
        .await?;
    Ok(reply.trim_end_matches(['\0', '\n']).to_owned())
}

fn verdict(reply: &str) -> Result<Verdict, ScanError> {
    match reply.strip_prefix("stream: ") {
        Some("OK") => Ok(Verdict::Clean),
        Some(name) if name.ends_with(" FOUND") => Ok(if name.starts_with("Heuristics.Limits.") {
            Verdict::Incomplete
        } else {
            Verdict::Infected
        }),
        _ if reply.starts_with("INSTREAM size limit exceeded") => Ok(Verdict::Incomplete),
        _ => Err(ScanError::Unavailable),
    }
}

/// Parses `ClamAV 1.5.5/28210/Sun Dec 13 06:26:32 2026` into time since the Unix epoch.
fn signature_time(version: &str) -> Option<Duration> {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let mut fields = version.split('/').nth(2)?.split_ascii_whitespace().skip(1);
    let month = MONTHS
        .iter()
        .position(|name| Some(*name) == fields.clone().next())? as u64
        + 1;
    let day: u64 = fields.nth(1)?.parse().ok()?;
    let mut clock = fields.next()?.split(':').map(str::parse::<u64>);
    let (hours, minutes, seconds) = (
        clock.next()?.ok()?,
        clock.next()?.ok()?,
        clock.next()?.ok()?,
    );
    let year: u64 = fields.next()?.parse().ok()?;
    if !(1970..=9999).contains(&year) || !(1..=31).contains(&day) || hours > 23 {
        return None;
    }
    // Civil date to days, with years starting in March so leap days come last.
    let (y, m) = if month > 2 {
        (year, month - 3)
    } else {
        (year - 1, month + 9)
    };
    let days = 365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + day - 1;
    let days = days.checked_sub(719_468)?;
    Some(Duration::from_secs(
        days * 86_400 + hours * 3600 + minutes * 60 + seconds,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_explicit_ok_is_clean() {
        assert_eq!(verdict("stream: OK"), Ok(Verdict::Clean));
        assert_eq!(verdict("stream: Eicar-Test FOUND"), Ok(Verdict::Infected));
        for reply in [
            "stream: Heuristics.Limits.Exceeded.MaxScanTime FOUND",
            "INSTREAM size limit exceeded. ERROR",
        ] {
            assert_eq!(verdict(reply), Ok(Verdict::Incomplete));
        }
        for reply in ["", "OK", "stream: OK but not really", "stream: ERROR"] {
            assert_eq!(verdict(reply), Err(ScanError::Unavailable));
        }
    }

    #[test]
    fn signature_dates_are_parsed() {
        for (text, seconds) in [
            ("ClamAV 1.5.5/28210/Sun Dec 13 06:26:32 2026", 1_797_143_192),
            ("ClamAV 1/1/Thu Jan  1 00:00:00 1970", 0),
            ("ClamAV 1/1/Thu Feb 29 00:00:00 2024", 1_709_164_800),
        ] {
            assert_eq!(signature_time(text), Some(Duration::from_secs(seconds)));
        }
        for text in ["", "ClamAV 1.5.5", "ClamAV 1/2/garbage"] {
            assert_eq!(signature_time(text), None);
        }
    }
}
