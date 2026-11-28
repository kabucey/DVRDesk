//! Ephemeral now-playing state — mirrors `nowPlaying*` fields from the old
//! Zustand store exactly. Never persisted; lives only in `App` for the
//! duration of a playback session.
//!
//! Not wired into `App` yet — real playback (double-click a recording) is
//! Phase 5. Kept here now so the state shape is settled ahead of that.
#![allow(dead_code)]

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordingKind {
    Episode,
    Movie,
}

#[derive(Debug, Clone)]
pub struct NowPlaying {
    pub id: String,
    pub title: String,
    pub file_path: Option<String>,
    /// Flat [start, end, start, end, ...] seconds, same shape as the old
    /// `nowPlayingCommercials: number[]`.
    pub commercials: Vec<f64>,
    pub manifest_url: Option<String>,
    pub resume_time: f64,
    /// Episode or movie for recordings; `None` for live channels and
    /// library videos. Whether the position syncs is decided by `live`,
    /// not by this.
    pub recording_kind: Option<RecordingKind>,
    /// A live channel rather than a recording or library video — no
    /// playback speed control, since there's nothing ahead to speed into.
    pub live: bool,
    /// The recording is too short to be real (`Recording::too_short`) —
    /// added to the error shown when it then fails to play.
    pub too_short: bool,
    /// Set while the recording is still being written, so the player can
    /// show how far playback trails the live edge.
    pub in_progress: Option<InProgress>,
}

/// Playback this close to the live edge counts as live: HLS segments and
/// mpv's buffer keep it from ever reaching zero.
pub const AT_LIVE_TOLERANCE_SECS: f64 = 30.0;

/// The wall-clock span of a recording that's still being written. Channels
/// DVR keeps every segment from the start, so playback position 0 is
/// `started_at` and the live edge is however long it's been recording.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InProgress {
    /// Unix seconds the recording began (the file's `created_at`).
    pub started_at: f64,
    /// Unix seconds the recording is scheduled to stop, when known.
    pub ends_at: Option<f64>,
}

/// Where playback sits relative to the live edge of an in-progress recording.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LiveLag {
    /// Seconds behind the edge (never negative).
    pub secs: f64,
    /// The live edge as a playback position: seconds recorded so far.
    pub edge: f64,
}

impl LiveLag {
    /// Within `AT_LIVE_TOLERANCE_SECS` of the edge.
    pub fn at_live(&self) -> bool {
        self.secs < AT_LIVE_TOLERANCE_SECS
    }
}

impl InProgress {
    /// `None` once the scheduled end has passed: the recording is just a
    /// recording then, with nothing live to trail.
    pub fn lag(&self, now: f64, position: f64) -> Option<LiveLag> {
        if self.ends_at.is_some_and(|end| now >= end) {
            return None;
        }
        let edge = (now - self.started_at).max(0.0);
        Some(LiveLag {
            secs: (edge - position).max(0.0),
            edge,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: f64 = 1_000_000.0;

    #[test]
    fn lag_is_wall_clock_elapsed_minus_position() {
        let ip = InProgress {
            started_at: START,
            ends_at: Some(START + 3600.0),
        };
        let lag = ip.lag(START + 600.0, 400.0).unwrap();
        assert_eq!(
            lag,
            LiveLag {
                secs: 200.0,
                edge: 600.0
            }
        );
        assert!(!lag.at_live());
    }

    #[test]
    fn near_the_edge_counts_as_live() {
        let ip = InProgress {
            started_at: START,
            ends_at: None,
        };
        assert!(ip.lag(START + 600.0, 590.0).unwrap().at_live());
        // mpv can report slightly past the wall-clock estimate.
        let past = ip.lag(START + 600.0, 605.0).unwrap();
        assert!(past.at_live());
        assert_eq!(past.secs, 0.0);
    }

    #[test]
    fn nothing_to_trail_once_the_recording_has_ended() {
        let ip = InProgress {
            started_at: START,
            ends_at: Some(START + 3600.0),
        };
        assert_eq!(ip.lag(START + 3600.0, 100.0), None);
        // An unknown end keeps counting.
        let open = InProgress {
            started_at: START,
            ends_at: None,
        };
        assert!(open.lag(START + 9000.0, 100.0).is_some());
    }
}
