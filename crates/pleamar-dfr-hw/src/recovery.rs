//! Suspend/resume (`PrepareForSleep`) and USB/BCE hotplug recovery supervisor.

use crate::HwError;
use std::time::{Duration, Instant};

/// Current lifecycle state of the hardware backend stack.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HardwareState {
    /// DRM, evdev, and backlight handles are healthy.
    Healthy,
    /// System is currently suspended (`PrepareForSleep(true)`).
    Suspended,
    /// One or more hardware handles were lost and are waiting to re-acquire.
    Recovering { attempt: u32, next_retry: Instant },
    /// Recovery exhausted `max_attempts`.
    Failed,
}

/// Directive returned by [`RecoverySupervisor`] to the daemon event loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryAction {
    /// Hardware is healthy or system is asleep; no recovery action needed.
    None,
    /// Attempt to re-open/re-acquire hardware handles immediately.
    ReacquireNow,
    /// Wait until `Instant` before the next re-acquire attempt.
    WaitUntil(Instant),
}

/// Exponential-backoff settings for hardware re-acquisition.
#[derive(Debug, Clone)]
pub struct RecoveryConfig {
    /// Delay after the first failed re-acquire attempt.
    pub initial_backoff: Duration,
    /// Upper bound on backoff delay between attempts.
    pub max_backoff: Duration,
    /// Optional cap on consecutive failed re-acquire attempts (`None` = unlimited).
    pub max_attempts: Option<u32>,
}

impl Default for RecoveryConfig {
    fn default() -> Self {
        Self {
            initial_backoff: Duration::from_millis(100),
            max_backoff: Duration::from_secs(2),
            max_attempts: None,
        }
    }
}

/// Coordinates graceful teardown/re-acquisition across S3/s2idle sleep and
/// Intel T1/T2 USB/BCE disconnects.
#[derive(Debug)]
pub struct RecoverySupervisor {
    config: RecoveryConfig,
    state: HardwareState,
}

impl RecoverySupervisor {
    /// Creates a new supervisor starting in [`HardwareState::Healthy`].
    #[must_use]
    pub fn new(config: RecoveryConfig) -> Self {
        Self {
            config,
            state: HardwareState::Healthy,
        }
    }

    /// Returns the current [`HardwareState`].
    #[must_use]
    pub fn state(&self) -> HardwareState {
        self.state
    }

    /// Handles `org.freedesktop.login1.Manager.PrepareForSleep(sleeping)` notifications.
    pub fn on_prepare_for_sleep(&mut self, sleeping: bool, now: Instant) -> RecoveryAction {
        if sleeping {
            self.state = HardwareState::Suspended;
            RecoveryAction::None
        } else {
            self.state = HardwareState::Recovering {
                attempt: 0,
                next_retry: now,
            };
            RecoveryAction::ReacquireNow
        }
    }

    /// Evaluates an operational hardware error and transitions into recovery if
    /// the error indicates hot-unplug or bus reset (`ENODEV`, `EIO`, `EPIPE`, etc.).
    pub fn on_hardware_error(&mut self, err: &HwError, now: Instant) -> RecoveryAction {
        if self.state == HardwareState::Suspended || !err.is_recoverable_disconnect() {
            return RecoveryAction::None;
        }
        self.state = HardwareState::Recovering {
            attempt: 0,
            next_retry: now,
        };
        RecoveryAction::ReacquireNow
    }

    /// Checks whether a scheduled recovery retry is due at `now`.
    pub fn poll_recovery(&mut self, now: Instant) -> RecoveryAction {
        match self.state {
            HardwareState::Recovering { next_retry, .. } => {
                if now >= next_retry {
                    RecoveryAction::ReacquireNow
                } else {
                    RecoveryAction::WaitUntil(next_retry)
                }
            }
            _ => RecoveryAction::None,
        }
    }

    /// Marks hardware handles as successfully re-acquired.
    pub fn mark_recovered(&mut self) {
        self.state = HardwareState::Healthy;
    }

    /// Records a failed re-acquisition attempt and schedules the next exponential backoff.
    pub fn mark_attempt_failed(&mut self, now: Instant) -> RecoveryAction {
        let next_attempt = match self.state {
            HardwareState::Recovering { attempt, .. } => attempt.saturating_add(1),
            _ => 1,
        };
        if let Some(max) = self.config.max_attempts
            && next_attempt >= max
        {
            self.state = HardwareState::Failed;
            return RecoveryAction::None;
        }
        let shift = next_attempt.saturating_sub(1).min(16);
        let factor = 1u32 << shift;
        let delay = self
            .config
            .initial_backoff
            .saturating_mul(factor)
            .min(self.config.max_backoff);
        let next_retry = now + delay;
        self.state = HardwareState::Recovering {
            attempt: next_attempt,
            next_retry,
        };
        RecoveryAction::WaitUntil(next_retry)
    }
}
