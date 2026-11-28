//! Playing a recording that's still being written from its raw file
//! (`/dvr/files/{id}/stream.mpg`) rather than the DVR's HLS.
//!
//! The HLS path transcodes on demand at about real time, so mpv could only
//! buffer 15-20 s ahead and every skip past that waited on the DVR. The raw
//! file reads at network speed (~100 MB/s on a LAN), which is what makes
//! skipping forward instant for several minutes ahead.
//!
//! The catch is that a growing file has no known size, so mpv can't seek
//! into the part it hasn't read: it reads linearly from wherever it opened.
//! So jumps outside what's buffered reopen the file at a byte offset (mpv's
//! `slice://` protocol) estimated from known (time, byte) anchors, with
//! `rebase-start-time=no` so mpv reports the stream's own timestamps and a
//! slice opened anywhere still maps back to recording time.

/// MPEG-TS timestamps are 33 bits at 90 kHz and wrap about every 26.5 h.
pub const PTS_WRAP_SECS: f64 = 8_589_934_592.0 / 90_000.0;
/// Slices start on a transport packet boundary.
const TS_PACKET: u64 = 188;
/// A jump opens the file this far before its target, so it lands just short
/// and the exact seek is then into data already read.
pub const LEAD_SECS: f64 = 3.0;
/// Seeks stop this far short of the live edge, where the file ends.
pub const EDGE_MARGIN_SECS: f64 = 10.0;
/// A seek this far past the end of what's downloaded waits for the
/// download (at network speed, well under a second) rather than reopening.
pub const WAIT_AHEAD_SECS: f64 = 20.0;
/// How long a seek waits for its target to be downloaded before giving up
/// and reopening the file there.
pub const WAIT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
/// A landing further past the target than this reopens earlier.
const OVERSHOOT_SECS: f64 = 2.0;

/// What's needed to play an in-progress recording from its raw file,
/// from the DVR's `mediainfo.json` plus the recording's start time.
#[derive(Debug, Clone, PartialEq)]
pub struct GrowingSource {
    /// The raw `stream.mpg` URL.
    pub url: String,
    /// Timestamp (seconds) of the file's first frame: recording time 0.
    pub first_pts: f64,
    /// Unix seconds the recording began, for the live edge.
    pub started_at: f64,
    /// Size in bytes and duration in seconds when the info was read.
    pub size: u64,
    pub duration: f64,
}

/// One open of the file at a byte offset.
#[derive(Debug, Clone, PartialEq)]
pub struct Load {
    /// The slice URL opened; until mpv reports it as its path, what mpv
    /// says still describes the previous load.
    pub url: String,
    pub offset: u64,
    /// Recording time this load is meant to play from.
    pub target: f64,
    /// Whether this slice's timestamps started past a wrap, set once its
    /// first timestamp is seen (`None` until then).
    pub wrapped: Option<bool>,
    /// Playback has reached `target` (or given up trying).
    pub settled: bool,
    /// Reopens after landing past the target.
    pub retries: u8,
    /// When the current target was set.
    pub since: std::time::Instant,
}

#[derive(Debug, Clone)]
pub struct Growing {
    pub src: GrowingSource,
    /// (recording seconds, byte offset), sorted by seconds.
    anchors: Vec<(f64, f64)>,
    pub load: Load,
}

impl Growing {
    /// Nothing is planned yet: call `plan` for the first load.
    pub fn new(src: GrowingSource) -> Self {
        let mut anchors = vec![(0.0, 0.0)];
        if src.duration > 0.0 && src.size > 0 {
            anchors.push((src.duration, src.size as f64));
        }
        Growing {
            src,
            anchors,
            load: Load {
                url: String::new(),
                offset: 0,
                target: 0.0,
                wrapped: None,
                settled: false,
                retries: 0,
                since: std::time::Instant::now(),
            },
        }
    }

    /// Sets up a new load for `target` and returns the slice URL to open.
    pub fn plan(&mut self, target: f64, retries: u8) -> String {
        let offset = if target <= LEAD_SECS {
            0
        } else {
            self.offset_for(target - LEAD_SECS)
        };
        let url = format!("slice://{offset}@{}", self.src.url);
        self.load = Load {
            url: url.clone(),
            offset,
            target,
            wrapped: None,
            settled: false,
            retries,
            since: std::time::Instant::now(),
        };
        url
    }

    /// Byte offset for recording time `secs`, interpolated between the
    /// nearest anchors (extrapolated past the last one) and aligned down to
    /// a transport packet.
    pub fn offset_for(&self, secs: f64) -> u64 {
        let a = &self.anchors;
        let i = a.partition_point(|&(s, _)| s <= secs);
        let (lo, hi) = if a.len() < 2 {
            return 0;
        } else if i == 0 {
            (a[0], a[1])
        } else if i >= a.len() {
            (a[a.len() - 2], a[a.len() - 1])
        } else {
            (a[i - 1], a[i])
        };
        let rate = if hi.0 > lo.0 {
            (hi.1 - lo.1) / (hi.0 - lo.0)
        } else {
            0.0
        };
        let bytes = (lo.1 + (secs - lo.0) * rate).max(0.0) as u64;
        bytes / TS_PACKET * TS_PACKET
    }

    /// Records where a slice actually started, refining later estimates.
    /// Anchors closer than a few seconds to an existing one replace it.
    pub fn add_anchor(&mut self, secs: f64, bytes: u64) {
        if bytes == 0 || !secs.is_finite() || secs <= 0.0 {
            return;
        }
        self.anchors.retain(|&(s, _)| (s - secs).abs() > 3.0);
        let i = self.anchors.partition_point(|&(s, _)| s < secs);
        self.anchors.insert(i, (secs, bytes as f64));
    }

    /// Recording seconds for one of mpv's raw timestamps in the current load.
    pub fn rec_secs(&self, raw: f64) -> f64 {
        let wrap = if self.load.wrapped == Some(true) {
            PTS_WRAP_SECS
        } else {
            0.0
        };
        raw - self.src.first_pts + wrap
    }

    /// mpv's raw timestamp for recording time `secs` in the current load.
    pub fn raw_for(&self, secs: f64) -> f64 {
        let wrap = if self.load.wrapped == Some(true) {
            PTS_WRAP_SECS
        } else {
            0.0
        };
        secs + self.src.first_pts - wrap
    }

    /// Called with the first timestamp seen in a new load: works out the
    /// wrap and anchors the offset. Returns whether it landed too far past
    /// its target and should reopen earlier.
    pub fn observe_start(&mut self, first_raw: f64) -> bool {
        self.load.wrapped = Some(first_raw < self.src.first_pts - 60.0);
        let landed = self.rec_secs(first_raw);
        self.add_anchor(landed, self.load.offset);
        landed > self.load.target + OVERSHOOT_SECS && self.load.retries < 2 && self.load.offset > 0
    }

    /// Seconds recorded so far, by the wall clock.
    pub fn edge(&self, now: f64) -> f64 {
        (now - self.src.started_at).max(0.0)
    }

    /// Keeps a seek target inside what's been recorded.
    pub fn clamp(&self, secs: f64, now: f64) -> f64 {
        secs.clamp(0.0, (self.edge(now) - EDGE_MARGIN_SECS).max(0.0))
    }
}

/// `seekable-ranges` from mpv's `demuxer-cache-state` (JSON), as raw
/// (start, end) timestamps.
pub fn parse_ranges(cache_state: &str) -> Vec<(f64, f64)> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(cache_state) else {
        return Vec::new();
    };
    v.get("seekable-ranges")
        .and_then(|r| r.as_array())
        .map(|ranges| {
            ranges
                .iter()
                .filter_map(|r| Some((r.get("start")?.as_f64()?, r.get("end")?.as_f64()?)))
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn src() -> GrowingSource {
        GrowingSource {
            url: "http://dvr/dvr/files/1/stream.mpg".into(),
            first_pts: 27_400.0,
            started_at: 1_000_000.0,
            size: 3_000_000_000,
            duration: 3000.0,
        }
    }

    #[test]
    fn offsets_interpolate_and_align_to_packets() {
        let g = Growing::new(src());
        let off = g.offset_for(1500.0);
        assert_eq!(off % TS_PACKET, 0);
        assert!((off as f64 - 1.5e9).abs() < 188.0);
        // Past the last anchor: extrapolated at the same rate.
        assert!(g.offset_for(3100.0) > 3_000_000_000);
    }

    #[test]
    fn a_measured_landing_corrects_later_estimates() {
        let mut g = Growing::new(src());
        // 1.2 GB actually held 1242 s, not the 1200 s the average implies.
        g.add_anchor(1242.0, 1_200_000_000);
        let off = g.offset_for(1242.0);
        assert!((off as f64 - 1.2e9).abs() < 188.0);
    }

    #[test]
    fn plan_opens_a_slice_just_before_the_target() {
        let mut g = Growing::new(src());
        let url = g.plan(600.0, 0);
        assert_eq!(
            url,
            format!("slice://{}@{}", g.offset_for(597.0), src().url)
        );
        assert_eq!(g.load.target, 600.0);
        // Near the start, from the very beginning.
        assert!(g.plan(1.0, 0).starts_with("slice://0@"));
    }

    #[test]
    fn timestamps_map_to_recording_time_across_a_wrap() {
        let mut g = Growing::new(src());
        g.plan(600.0, 0);
        assert!(!g.observe_start(27_400.0 + 598.0));
        assert_eq!(g.rec_secs(27_400.0 + 610.0), 610.0);
        assert_eq!(g.raw_for(610.0), 27_400.0 + 610.0);

        // A slice opened after the 33-bit clock wrapped starts near zero.
        let mut late = Growing::new(GrowingSource {
            first_pts: 95_000.0,
            ..src()
        });
        late.plan(1000.0, 0);
        let raw = 95_000.0 + 998.0 - PTS_WRAP_SECS;
        assert!(!late.observe_start(raw));
        assert!((late.rec_secs(raw) - 998.0).abs() < 1e-6);
        assert!((late.raw_for(998.0) - raw).abs() < 1e-6);
    }

    #[test]
    fn overshooting_reopens_at_most_twice() {
        let mut g = Growing::new(src());
        g.plan(1200.0, 0);
        assert!(g.observe_start(27_400.0 + 1240.0));
        g.plan(1200.0, 2);
        assert!(!g.observe_start(27_400.0 + 1240.0));
    }

    #[test]
    fn seeks_stay_short_of_the_live_edge() {
        let g = Growing::new(src());
        let now = 1_000_000.0 + 500.0;
        assert_eq!(g.clamp(10_000.0, now), 490.0);
        assert_eq!(g.clamp(-5.0, now), 0.0);
    }

    #[test]
    fn parses_mpv_cache_ranges() {
        let s = r#"{"cache-end":29162.2,"seekable-ranges":[{"start":28643.9,"end":29161.9}]}"#;
        assert_eq!(parse_ranges(s), vec![(28643.9, 29161.9)]);
        assert!(parse_ranges("nonsense").is_empty());
    }
}
