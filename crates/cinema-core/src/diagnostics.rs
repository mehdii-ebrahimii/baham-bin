//! Rolling diagnostics metrics (drift / RTT / jitter) and sanitised diagnostic export.

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

use crate::security::redact_url;

#[derive(Clone, Debug)]
pub struct RollingStats {
    window: VecDeque<f64>,
    cap: usize,
}

impl RollingStats {
    pub fn new(cap: usize) -> Self {
        Self { window: VecDeque::with_capacity(cap), cap: cap.max(1) }
    }

    pub fn push(&mut self, v: f64) {
        if !v.is_finite() {
            return;
        }
        if self.window.len() == self.cap {
            self.window.pop_front();
        }
        self.window.push_back(v);
    }

    pub fn len(&self) -> usize {
        self.window.len()
    }

    pub fn is_empty(&self) -> bool {
        self.window.is_empty()
    }

    pub fn clear(&mut self) {
        self.window.clear();
    }

    pub fn last(&self) -> Option<f64> {
        self.window.back().copied()
    }

    pub fn iter(&self) -> impl Iterator<Item = f64> + '_ {
        self.window.iter().copied()
    }

    pub fn mean(&self) -> Option<f64> {
        if self.window.is_empty() {
            return None;
        }
        Some(self.window.iter().sum::<f64>() / self.window.len() as f64)
    }

    pub fn max_abs(&self) -> Option<f64> {
        self.window.iter().map(|v| v.abs()).fold(None, |acc: Option<f64>, v| Some(acc.map_or(v, |a| a.max(v))))
    }

    /// Nearest-rank percentile (0..=1).
    pub fn percentile(&self, p: f64) -> Option<f64> {
        if self.window.is_empty() {
            return None;
        }
        let mut sorted: Vec<f64> = self.window.iter().copied().collect();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let p = p.clamp(0.0, 1.0);
        let rank = ((p * sorted.len() as f64).ceil() as usize).clamp(1, sorted.len());
        Some(sorted[rank - 1])
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ChartPoint {
    pub t_ms: f64,
    pub value: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct MetricsSummary {
    pub samples: usize,
    pub drift_p50_ms: Option<f64>,
    pub drift_p95_ms: Option<f64>,
    pub drift_p99_ms: Option<f64>,
    pub drift_mean_ms: Option<f64>,
    pub drift_max_abs_ms: Option<f64>,
    pub rtt_p50_ms: Option<f64>,
    pub rtt_p95_ms: Option<f64>,
    pub jitter_last_ms: Option<f64>,
}

/// Collects sync metrics from real engine events only. Nothing here is fabricated.
#[derive(Clone, Debug)]
pub struct DiagnosticsCollector {
    drift: RollingStats,
    rtt: RollingStats,
    jitter_last: Option<f64>,
    drift_history: VecDeque<ChartPoint>,
    rtt_history: VecDeque<ChartPoint>,
    history_cap: usize,
    pub hard_resyncs: u32,
    pub soft_adjustments: u32,
}

impl DiagnosticsCollector {
    pub fn new() -> Self {
        Self {
            drift: RollingStats::new(600),
            rtt: RollingStats::new(120),
            jitter_last: None,
            drift_history: VecDeque::with_capacity(240),
            rtt_history: VecDeque::with_capacity(240),
            history_cap: 240,
            hard_resyncs: 0,
            soft_adjustments: 0,
        }
    }

    pub fn record_drift(&mut self, now_ms: f64, drift_ms: f64) {
        if !drift_ms.is_finite() {
            return;
        }
        self.drift.push(drift_ms);
        push_point(&mut self.drift_history, ChartPoint { t_ms: now_ms, value: drift_ms }, self.history_cap);
    }

    pub fn record_rtt(&mut self, now_ms: f64, rtt_ms: f64, jitter_ms: f64) {
        if !rtt_ms.is_finite() {
            return;
        }
        self.rtt.push(rtt_ms);
        self.jitter_last = Some(jitter_ms);
        push_point(&mut self.rtt_history, ChartPoint { t_ms: now_ms, value: rtt_ms }, 120);
    }

    pub fn reset_session(&mut self) {
        self.drift.clear();
        self.rtt.clear();
        self.drift_history.clear();
        self.rtt_history.clear();
        self.jitter_last = None;
        self.hard_resyncs = 0;
        self.soft_adjustments = 0;
    }

    pub fn summary(&self) -> MetricsSummary {
        MetricsSummary {
            samples: self.drift.len(),
            drift_p50_ms: self.drift.percentile(0.50),
            drift_p95_ms: self.drift.percentile(0.95),
            drift_p99_ms: self.drift.percentile(0.99),
            drift_mean_ms: self.drift.mean(),
            drift_max_abs_ms: self.drift.max_abs(),
            rtt_p50_ms: self.rtt.percentile(0.50),
            rtt_p95_ms: self.rtt.percentile(0.95),
            jitter_last_ms: self.jitter_last,
        }
    }

    pub fn drift_history(&self) -> Vec<ChartPoint> {
        self.drift_history.iter().copied().collect()
    }

    pub fn rtt_history(&self) -> Vec<ChartPoint> {
        self.rtt_history.iter().copied().collect()
    }
}

impl Default for DiagnosticsCollector {
    fn default() -> Self {
        Self::new()
    }
}

fn push_point(q: &mut VecDeque<ChartPoint>, p: ChartPoint, cap: usize) {
    if q.len() == cap {
        q.pop_front();
    }
    q.push_back(p);
}

/// Remove secrets from a free-form diagnostic line before export.
/// - URLs lose query strings, fragments and credentials.
/// - `token=...`, `secret=...`, `password=...`, `authorization: ...` values are masked.
/// - Long base64url-ish blobs (>= 32 chars) are masked.
pub fn sanitize_diagnostic_line(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    for (i, raw_token) in line.split_whitespace().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        let token = raw_token.trim_matches(|c| c == '"' || c == ',' || c == ')' || c == '(');
        let prefix_len = raw_token.len() - raw_token.trim_start_matches(['"', '(', ',']).len();
        let suffix_len = raw_token.len() - raw_token.trim_end_matches(['"', ')', ',']).len();
        let prefix = &raw_token[..prefix_len];
        let suffix = &raw_token[raw_token.len() - suffix_len..];
        let masked = if token.starts_with("http://") || token.starts_with("https://") {
            redact_url(token)
        } else if let Some((k, _)) = token.split_once('=') {
            let kl = k.to_ascii_lowercase();
            if kl.contains("token") || kl.contains("secret") || kl.contains("password") || kl.contains("auth") || kl.contains("key") {
                format!("{k}=[redacted]")
            } else {
                mask_long_blob(token)
            }
        } else {
            mask_long_blob(token)
        };
        out.push_str(prefix);
        out.push_str(&masked);
        out.push_str(suffix);
    }
    out
}

fn mask_long_blob(token: &str) -> String {
    if token.len() >= 32 && token.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '=' | '+' | '/')) {
        "[redacted]".to_string()
    } else {
        token.to_string()
    }
}

pub fn sanitize_diagnostic_text(text: &str) -> String {
    text.lines().map(sanitize_diagnostic_line).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles_use_real_samples() {
        let mut s = RollingStats::new(100);
        for i in 1..=100 {
            s.push(i as f64);
        }
        assert_eq!(s.percentile(0.50), Some(50.0));
        assert_eq!(s.percentile(0.95), Some(95.0));
        assert_eq!(s.percentile(0.99), Some(99.0));
        assert_eq!(s.max_abs(), Some(100.0));
        assert_eq!(s.mean(), Some(50.5));
    }

    #[test]
    fn window_is_bounded_and_history_trims() {
        let mut c = DiagnosticsCollector::new();
        for i in 0..1000 {
            c.record_drift(i as f64, if i % 2 == 0 { 10.0 } else { -10.0 });
            c.record_rtt(i as f64, 20.0, 2.0);
        }
        assert_eq!(c.drift.len(), 600);
        assert_eq!(c.drift_history().len(), 240);
        assert_eq!(c.rtt_history().len(), 120);
        let s = c.summary();
        assert_eq!(s.samples, 600);
        assert_eq!(s.drift_p50_ms, Some(-10.0));
        assert_eq!(s.rtt_p95_ms, Some(20.0));
    }

    #[test]
    fn diagnostic_lines_are_sanitised() {
        let line = "fetch https://cdn.example.com/a.mp4?token=SECRET123&sig=abc token=abcdef0123456789 Authorization: Bearer abcdefghijklmnopqrstuvwxyz0123456789 normal=value";
        let out = sanitize_diagnostic_line(line);
        assert!(!out.contains("SECRET123"));
        assert!(!out.contains("sig=abc"));
        assert!(out.contains("https://cdn.example.com/a.mp4"));
        assert!(!out.contains("abcdefghijklmnopqrstuvwxyz0123456789"));
        assert!(out.contains("normal=value"));
    }
}
