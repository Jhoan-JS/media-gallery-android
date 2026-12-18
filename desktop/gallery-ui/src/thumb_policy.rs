//! Retry temporarily failed grid work separately from a completed preview miss.

use std::time::Duration;

use gallery_core::{RgbaImage, VaultError};

/// First soft failure delay (Android transient read retry ~350 ms).
const THUMB_SOFT_BACKOFF_START_MS: u64 = 350;
/// Cap so post-sync backfill keeps moving without hammering Tato.
const THUMB_SOFT_BACKOFF_CAP_MS: u64 = 8_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThumbDisposition {
    /// Decoded preview ready for a GPU texture.
    Ready,
    /// Ignore (cancelled / vault locked mid-job); ask again next paint.
    Ignore,
    /// Soft miss — schedule another attempt after `after`.
    SoftRetry { attempt: u8, after: Duration },
    /// The current stage completed without a preview. The grid may try a fallback.
    Absent,
    /// Permanent failure (wrong account, etc.).
    HardMiss,
}

pub fn disposition_for_thumb_result(
    result: &gallery_core::Result<Option<RgbaImage>>,
    prior_attempts: u8,
) -> ThumbDisposition {
    match result {
        Ok(Some(_)) => ThumbDisposition::Ready,
        Err(VaultError::Locked) => ThumbDisposition::Ignore,
        Ok(None) | Err(VaultError::ThumbnailUnavailable) => ThumbDisposition::Absent,
        Err(VaultError::Connector {
            retryable: false, ..
        }) => ThumbDisposition::HardMiss,
        Err(_) => {
            let attempt = prior_attempts.saturating_add(1);
            ThumbDisposition::SoftRetry {
                attempt,
                after: soft_backoff(attempt),
            }
        }
    }
}

pub fn soft_backoff(attempt: u8) -> Duration {
    let shift = attempt.saturating_sub(1).min(4);
    let ms = (THUMB_SOFT_BACKOFF_START_MS << shift).min(THUMB_SOFT_BACKOFF_CAP_MS);
    Duration::from_millis(ms)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gallery_core::VaultError;

    #[test]
    fn source_unavailable_during_sync_soft_retries_instead_of_hard_miss() {
        let err: gallery_core::Result<Option<RgbaImage>> = Err(VaultError::Connector {
            message: "connector source unavailable".into(),
            retryable: true,
        });
        // Prior policy stopped after 2 retryable failures → permanent blank mid-sync.
        assert_eq!(
            disposition_for_thumb_result(&err, 2),
            ThumbDisposition::SoftRetry {
                attempt: 3,
                after: soft_backoff(3),
            }
        );
        assert_eq!(
            disposition_for_thumb_result(&err, 40),
            ThumbDisposition::SoftRetry {
                attempt: 41,
                after: soft_backoff(41),
            }
        );
        assert!(soft_backoff(41) <= Duration::from_millis(THUMB_SOFT_BACKOFF_CAP_MS));
    }

    #[test]
    fn completed_preview_absence_can_advance_to_the_next_stage() {
        let none: gallery_core::Result<Option<RgbaImage>> = Ok(None);
        let unavailable: gallery_core::Result<Option<RgbaImage>> =
            Err(VaultError::ThumbnailUnavailable);
        assert_eq!(
            disposition_for_thumb_result(&none, 0),
            ThumbDisposition::Absent
        );
        assert_eq!(
            disposition_for_thumb_result(&unavailable, 0),
            ThumbDisposition::Absent
        );
    }

    #[test]
    fn permanent_connector_errors_still_hard_miss() {
        let err: gallery_core::Result<Option<RgbaImage>> = Err(VaultError::Connector {
            message: "different account".into(),
            retryable: false,
        });
        assert_eq!(
            disposition_for_thumb_result(&err, 0),
            ThumbDisposition::HardMiss
        );
    }

    #[test]
    fn locked_cancel_is_ignored_so_viewport_can_requeue() {
        let err: gallery_core::Result<Option<RgbaImage>> = Err(VaultError::Locked);
        assert_eq!(
            disposition_for_thumb_result(&err, 5),
            ThumbDisposition::Ignore
        );
    }
}
