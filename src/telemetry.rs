use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Clone, Default)]
pub struct ChannelDemuxStats {
    pub packets_written: u64,
    pub bytes_video: u64,
    pub last_packet_at: Option<u64>,
}

#[derive(Clone, Default)]
pub struct DemuxStatsSnapshot {
    pub packets_total: u64,
    pub packets_written: u64,
    pub bytes_in: u64,
    pub bytes_video: u64,
    pub channels: BTreeMap<u8, ChannelDemuxStats>,
}

#[derive(Clone)]
pub struct TelemetryConfig {
    pub base_url: String,
    pub user: Option<String>,
    pub password: Option<String>,
    pub telemetry_dir: PathBuf,
    pub status_seconds: u64,
    pub status_interval_seconds: u64,
    pub info_interval_seconds: u64,
    pub health_enabled: bool,
    pub health_check_interval_seconds: u64,
    pub packet_stall_seconds: u64,
    pub shared_telemetry: Option<SharedTelemetrySnapshot>,
}

pub type SharedDemuxStats = Arc<Mutex<DemuxStatsSnapshot>>;
pub type SharedTelemetrySnapshot = Arc<Mutex<TelemetrySnapshot>>;

pub struct TelemetryWorker {
    running: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl TelemetryWorker {
    pub fn stop(mut self) {
        self.running.store(false, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[derive(Clone, Default)]
pub struct TelemetrySnapshot {
    pub status: BTreeMap<String, String>,
    pub info: BTreeMap<String, String>,
    pub last_status_fetch_at: Option<u64>,
    pub last_info_fetch_at: Option<u64>,
    pub last_error: Option<String>,
    pub health: Option<HealthReport>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HealthLevel {
    Ok,
    Warning,
    Critical,
    Disabled,
}

impl HealthLevel {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Warning => "warning",
            Self::Critical => "critical",
            Self::Disabled => "disabled",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HealthReport {
    pub level: HealthLevel,
    pub checked_at: u64,
    pub reasons: Vec<String>,
}

pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn start_worker(
    cfg: TelemetryConfig,
    demux_stats: SharedDemuxStats,
) -> io::Result<TelemetryWorker> {
    fs::create_dir_all(&cfg.telemetry_dir)?;
    let running = Arc::new(AtomicBool::new(true));
    let thread_running = Arc::clone(&running);

    let handle = thread::spawn(move || {
        let mut state = TelemetrySnapshot::default();
        let mut last_info_attempt = None;
        let mut last_health_log_at = None;

        while thread_running.load(Ordering::SeqCst) {
            let now = now_unix_secs();
            let should_fetch_info = last_info_attempt
                .map(|ts| now.saturating_sub(ts) >= cfg.info_interval_seconds)
                .unwrap_or(true);

            if should_fetch_info {
                last_info_attempt = Some(now);
                match fetch_endpoint(&cfg, "info.cgi", Some(cfg.status_seconds)) {
                    Ok(body) => {
                        state.info = parse_info_body(&body);
                        state.last_info_fetch_at = Some(now_unix_secs());
                        state.last_error = None;
                    }
                    Err(e) => state.last_error = Some(format!("info.cgi: {e}")),
                }
            }

            match fetch_endpoint(&cfg, "status.cgi", Some(cfg.status_seconds)) {
                Ok(body) => {
                    merge_status_body(&mut state.status, &body);
                    state.last_status_fetch_at = Some(now_unix_secs());
                    state.last_error = None;
                }
                Err(e) => state.last_error = Some(format!("status.cgi: {e}")),
            }

            let demux = demux_stats.lock().map(|s| s.clone()).unwrap_or_default();
            let health = evaluate_health(
                &state,
                &demux,
                now_unix_secs(),
                cfg.health_enabled,
                cfg.status_seconds + cfg.status_interval_seconds.saturating_mul(3),
                cfg.packet_stall_seconds,
            );
            state.health = Some(health.clone());

            if let Some(shared_telemetry) = &cfg.shared_telemetry {
                if let Ok(mut snapshot) = shared_telemetry.lock() {
                    *snapshot = state.clone();
                }
            }

            if cfg.health_enabled
                && health.level != HealthLevel::Ok
                && last_health_log_at
                    .map(|ts| {
                        health.checked_at.saturating_sub(ts) >= cfg.health_check_interval_seconds
                    })
                    .unwrap_or(true)
            {
                eprintln!(
                    "[health] status={} reasons={}",
                    health.level.as_str(),
                    health.reasons.join(",")
                );
                last_health_log_at = Some(health.checked_at);
            }

            if let Err(e) = write_all_snapshots(&cfg.telemetry_dir, &cfg.base_url, &state, &demux) {
                state.last_error = Some(format!("write telemetry: {e}"));
            }

            sleep_interruptible(
                &thread_running,
                Duration::from_secs(cfg.status_interval_seconds),
            );
        }
    });

    Ok(TelemetryWorker {
        running,
        handle: Some(handle),
    })
}

pub fn evaluate_health(
    telemetry: &TelemetrySnapshot,
    demux: &DemuxStatsSnapshot,
    now: u64,
    enabled: bool,
    telemetry_stale_seconds: u64,
    packet_stall_seconds: u64,
) -> HealthReport {
    if !enabled {
        return HealthReport {
            level: HealthLevel::Disabled,
            checked_at: now,
            reasons: Vec::new(),
        };
    }

    let mut level = HealthLevel::Ok;
    let mut reasons = Vec::new();

    match telemetry.last_status_fetch_at {
        Some(ts) if now.saturating_sub(ts) <= telemetry_stale_seconds => {}
        Some(ts) => mark(
            &mut level,
            HealthLevel::Warning,
            &mut reasons,
            format!("telemetry_stale:{}s", now.saturating_sub(ts)),
        ),
        None => mark(
            &mut level,
            HealthLevel::Warning,
            &mut reasons,
            "telemetry_never_fetched".to_string(),
        ),
    }

    if let Some(error) = &telemetry.last_error {
        mark(
            &mut level,
            HealthLevel::Warning,
            &mut reasons,
            format!("telemetry_error:{error}"),
        );
    }

    if let Some(disk) = telemetry.status.get("HardDiskOK") {
        if !disk.eq_ignore_ascii_case("ok") {
            mark(
                &mut level,
                HealthLevel::Critical,
                &mut reasons,
                format!("disk:{disk}"),
            );
        }
    }

    if let Some(record_on) = telemetry.status.get("RecordOn") {
        if !record_on.eq_ignore_ascii_case("yes") {
            mark(
                &mut level,
                HealthLevel::Warning,
                &mut reasons,
                format!("recording:{record_on}"),
            );
        }
    }

    if demux.packets_written == 0 {
        mark(
            &mut level,
            HealthLevel::Warning,
            &mut reasons,
            "video_packets_not_seen".to_string(),
        );
    }

    for (channel, stats) in &demux.channels {
        if let Some(last_packet_at) = stats.last_packet_at {
            let age = now.saturating_sub(last_packet_at);
            if age > packet_stall_seconds {
                mark(
                    &mut level,
                    HealthLevel::Critical,
                    &mut reasons,
                    format!("ch{channel}_packet_stall:{age}s"),
                );
            }
        }
    }

    HealthReport {
        level,
        checked_at: now,
        reasons,
    }
}

fn mark(
    level: &mut HealthLevel,
    new_level: HealthLevel,
    reasons: &mut Vec<String>,
    reason: String,
) {
    if level_rank(&new_level) > level_rank(level) {
        *level = new_level;
    }
    reasons.push(reason);
}

fn level_rank(level: &HealthLevel) -> u8 {
    match level {
        HealthLevel::Disabled => 0,
        HealthLevel::Ok => 1,
        HealthLevel::Warning => 2,
        HealthLevel::Critical => 3,
    }
}

fn sleep_interruptible(running: &AtomicBool, duration: Duration) {
    let deadline = SystemTime::now() + duration;
    while running.load(Ordering::SeqCst) {
        if SystemTime::now() >= deadline {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
}

fn fetch_endpoint(
    cfg: &TelemetryConfig,
    endpoint: &str,
    max_time: Option<u64>,
) -> io::Result<String> {
    let mut cmd = Command::new("curl");
    cmd.arg("-sS").arg("--fail").arg("--digest");
    if let Some(seconds) = max_time {
        if seconds > 0 {
            cmd.arg("--max-time").arg(seconds.to_string());
        }
    }
    if let (Some(user), Some(password)) = (&cfg.user, &cfg.password) {
        cmd.arg("-u").arg(format!("{user}:{password}"));
    }
    cmd.arg(format!(
        "{}/{}",
        cfg.base_url.trim_end_matches('/'),
        endpoint
    ));
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());

    let output = cmd.output()?;
    if output.status.success() || (max_time.unwrap_or(0) > 0 && output.status.code() == Some(28)) {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }

    let stderr = String::from_utf8_lossy(&output.stderr);
    Err(io::Error::other(format!(
        "curl exited with {}: {}",
        output.status,
        stderr.trim()
    )))
}

#[cfg(test)]
fn parse_status_body(body: &str) -> BTreeMap<String, String> {
    let mut values = BTreeMap::new();
    merge_status_body(&mut values, body);
    values
}

pub fn merge_status_body(values: &mut BTreeMap<String, String>, body: &str) {
    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some((key, value)) = split_key_value(trimmed) {
            values.insert(key.to_string(), value.to_string());
        }
    }
}

fn split_key_value(line: &str) -> Option<(&str, &str)> {
    for sep in ['=', ':'] {
        if let Some(idx) = line.find(sep) {
            let key = line[..idx].trim();
            let value = line[idx + 1..].trim();
            if !key.is_empty() {
                return Some((key, value));
            }
        }
    }
    None
}

pub fn parse_info_body(body: &str) -> BTreeMap<String, String> {
    let mut values = BTreeMap::new();
    for line in body.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('<') || trimmed.starts_with("</") {
            continue;
        }
        let Some(close_tag_idx) = trimmed.find('>') else {
            continue;
        };
        let key = &trimmed[1..close_tag_idx];
        if key.is_empty() || key == "System" {
            continue;
        }
        let close_tag = format!("</{key}>");
        let Some(end_idx) = trimmed.find(&close_tag) else {
            continue;
        };
        let value = trimmed[close_tag_idx + 1..end_idx].trim();
        values.insert(key.to_string(), value.to_string());
    }
    values
}

fn write_all_snapshots(
    dir: &Path,
    base_url: &str,
    state: &TelemetrySnapshot,
    demux: &DemuxStatsSnapshot,
) -> io::Result<()> {
    write_atomic(
        &dir.join("status.json"),
        &status_json(&state.status, state.last_status_fetch_at),
    )?;
    write_atomic(
        &dir.join("info.json"),
        &status_json(&state.info, state.last_info_fetch_at),
    )?;
    write_atomic(
        &dir.join("current.json"),
        &current_json(base_url, state, demux),
    )
}

pub fn write_atomic(path: &Path, body: &str) -> io::Result<()> {
    let tmp_path = path.with_extension("tmp");
    {
        let mut file = File::create(&tmp_path)?;
        file.write_all(body.as_bytes())?;
        file.flush()?;
    }
    fs::rename(tmp_path, path)
}

fn status_json(values: &BTreeMap<String, String>, fetched_at: Option<u64>) -> String {
    let mut out = String::from("{\n  \"fetched_at\": ");
    push_optional_u64(&mut out, fetched_at);
    out.push_str(",\n  \"values\": ");
    push_string_map(&mut out, values, 2);
    out.push_str("\n}\n");
    out
}

fn current_json(base_url: &str, state: &TelemetrySnapshot, demux: &DemuxStatsSnapshot) -> String {
    let mut out = String::from("{\n  \"dvr\": {\n    \"base_url\": ");
    push_json_string(&mut out, base_url);
    out.push_str(",\n    \"status\": ");
    push_string_map(&mut out, &state.status, 4);
    out.push_str(",\n    \"info\": ");
    push_string_map(&mut out, &state.info, 4);
    out.push_str("\n  },\n  \"demux\": ");
    push_demux_stats(&mut out, demux);
    out.push_str(",\n  \"telemetry\": {\n    \"last_status_fetch_at\": ");
    push_optional_u64(&mut out, state.last_status_fetch_at);
    out.push_str(",\n    \"last_info_fetch_at\": ");
    push_optional_u64(&mut out, state.last_info_fetch_at);
    out.push_str(",\n    \"last_error\": ");
    push_optional_string(&mut out, state.last_error.as_deref());
    out.push_str("\n  },\n  \"health\": ");
    push_health_report(&mut out, state.health.as_ref());
    out.push_str("\n}\n");
    out
}

fn push_health_report(out: &mut String, health: Option<&HealthReport>) {
    let Some(health) = health else {
        out.push_str("null");
        return;
    };

    out.push_str("{\n    \"status\": ");
    push_json_string(out, health.level.as_str());
    out.push_str(",\n    \"checked_at\": ");
    out.push_str(&health.checked_at.to_string());
    out.push_str(",\n    \"reasons\": ");
    push_string_array(out, &health.reasons, 4);
    out.push_str("\n  }");
}

fn push_demux_stats(out: &mut String, demux: &DemuxStatsSnapshot) {
    out.push_str("{\n    \"packets_total\": ");
    out.push_str(&demux.packets_total.to_string());
    out.push_str(",\n    \"packets_written\": ");
    out.push_str(&demux.packets_written.to_string());
    out.push_str(",\n    \"bytes_in\": ");
    out.push_str(&demux.bytes_in.to_string());
    out.push_str(",\n    \"bytes_video\": ");
    out.push_str(&demux.bytes_video.to_string());
    out.push_str(",\n    \"channels\": {");
    for (idx, (channel, stats)) in demux.channels.iter().enumerate() {
        if idx == 0 {
            out.push('\n');
        } else {
            out.push_str(",\n");
        }
        out.push_str("      ");
        push_json_string(out, &channel.to_string());
        out.push_str(": { \"packets_written\": ");
        out.push_str(&stats.packets_written.to_string());
        out.push_str(", \"bytes_video\": ");
        out.push_str(&stats.bytes_video.to_string());
        out.push_str(", \"last_packet_at\": ");
        push_optional_u64(out, stats.last_packet_at);
        out.push_str(" }");
    }
    if !demux.channels.is_empty() {
        out.push('\n');
        out.push_str("    ");
    }
    out.push_str("}\n  }");
}

fn push_string_map(out: &mut String, values: &BTreeMap<String, String>, indent: usize) {
    out.push('{');
    for (idx, (key, value)) in values.iter().enumerate() {
        if idx == 0 {
            out.push('\n');
        } else {
            out.push_str(",\n");
        }
        out.push_str(&" ".repeat(indent + 2));
        push_json_string(out, key);
        out.push_str(": ");
        push_json_string(out, value);
    }
    if !values.is_empty() {
        out.push('\n');
        out.push_str(&" ".repeat(indent));
    }
    out.push('}');
}

fn push_string_array(out: &mut String, values: &[String], indent: usize) {
    out.push('[');
    for (idx, value) in values.iter().enumerate() {
        if idx == 0 {
            out.push('\n');
        } else {
            out.push_str(",\n");
        }
        out.push_str(&" ".repeat(indent + 2));
        push_json_string(out, value);
    }
    if !values.is_empty() {
        out.push('\n');
        out.push_str(&" ".repeat(indent));
    }
    out.push(']');
}

fn push_optional_u64(out: &mut String, value: Option<u64>) {
    match value {
        Some(v) => out.push_str(&v.to_string()),
        None => out.push_str("null"),
    }
}

fn push_optional_string(out: &mut String, value: Option<&str>) {
    match value {
        Some(v) => push_json_string(out, v),
        None => out.push_str("null"),
    }
}

fn push_json_string(out: &mut String, value: &str) {
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn parse_status_merges_partial_updates() {
        let mut values =
            parse_status_body("CurrentTime=2026/07/17 00:58:48\nHardDiskOK=Ok\nFreeHddSize=62G\n");
        merge_status_body(
            &mut values,
            "CurrentTime=2026/07/17 00:58:49\nPossibleRecordTime=35:05:00\n",
        );

        assert_eq!(
            values.get("CurrentTime").map(String::as_str),
            Some("2026/07/17 00:58:49")
        );
        assert_eq!(values.get("HardDiskOK").map(String::as_str), Some("Ok"));
        assert_eq!(
            values.get("PossibleRecordTime").map(String::as_str),
            Some("35:05:00")
        );
    }

    #[test]
    fn parse_info_extracts_system_fields() {
        let values = parse_info_body(
            "<System>\n  <ProtocolVersion>PDVR/1.0</ProtocolVersion>\n  <Model>H.264 Simple 8Ch Plus</Model>\n  <CameraCount>8</CameraCount>\n</System>\n",
        );

        assert_eq!(
            values.get("ProtocolVersion").map(String::as_str),
            Some("PDVR/1.0")
        );
        assert_eq!(
            values.get("Model").map(String::as_str),
            Some("H.264 Simple 8Ch Plus")
        );
        assert_eq!(values.get("CameraCount").map(String::as_str), Some("8"));
    }

    #[test]
    fn write_atomic_replaces_target_file() {
        let dir = std::env::temp_dir().join(format!(
            "pdvr_telemetry_test_{}_{}",
            std::process::id(),
            now_unix_secs()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join("status.json");

        write_atomic(&path, "{\"ok\":true}\n").expect("write json");
        let mut body = String::new();
        File::open(&path)
            .expect("open json")
            .read_to_string(&mut body)
            .expect("read json");

        assert_eq!(body, "{\"ok\":true}\n");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn evaluate_health_reports_ok_for_fresh_telemetry_and_packets() {
        let mut telemetry = TelemetrySnapshot {
            last_status_fetch_at: Some(100),
            ..TelemetrySnapshot::default()
        };
        telemetry
            .status
            .insert("HardDiskOK".to_string(), "Ok".to_string());
        telemetry
            .status
            .insert("RecordOn".to_string(), "Yes".to_string());

        let mut demux = DemuxStatsSnapshot {
            packets_written: 10,
            ..DemuxStatsSnapshot::default()
        };
        demux.channels.insert(
            1,
            ChannelDemuxStats {
                packets_written: 10,
                bytes_video: 100,
                last_packet_at: Some(99),
            },
        );

        let health = evaluate_health(&telemetry, &demux, 100, true, 20, 15);
        assert_eq!(health.level, HealthLevel::Ok);
        assert!(health.reasons.is_empty());
    }

    #[test]
    fn evaluate_health_escalates_dvr_and_packet_problems() {
        let mut telemetry = TelemetrySnapshot {
            last_status_fetch_at: Some(10),
            ..TelemetrySnapshot::default()
        };
        telemetry
            .status
            .insert("HardDiskOK".to_string(), "Fail".to_string());
        telemetry
            .status
            .insert("RecordOn".to_string(), "No".to_string());

        let mut demux = DemuxStatsSnapshot {
            packets_written: 1,
            ..DemuxStatsSnapshot::default()
        };
        demux.channels.insert(
            2,
            ChannelDemuxStats {
                packets_written: 1,
                bytes_video: 10,
                last_packet_at: Some(50),
            },
        );

        let health = evaluate_health(&telemetry, &demux, 100, true, 20, 15);
        assert_eq!(health.level, HealthLevel::Critical);
        assert!(health
            .reasons
            .iter()
            .any(|r| r.starts_with("telemetry_stale")));
        assert!(health.reasons.iter().any(|r| r == "disk:Fail"));
        assert!(health.reasons.iter().any(|r| r == "recording:No"));
        assert!(health
            .reasons
            .iter()
            .any(|r| r.starts_with("ch2_packet_stall")));
    }

    #[test]
    fn evaluate_health_can_be_disabled() {
        let health = evaluate_health(
            &TelemetrySnapshot::default(),
            &DemuxStatsSnapshot::default(),
            100,
            false,
            20,
            15,
        );
        assert_eq!(health.level, HealthLevel::Disabled);
        assert!(health.reasons.is_empty());
    }

    #[test]
    fn current_json_includes_health_state() {
        let telemetry = TelemetrySnapshot {
            last_status_fetch_at: Some(100),
            health: Some(HealthReport {
                level: HealthLevel::Warning,
                checked_at: 101,
                reasons: vec!["recording:No".to_string()],
            }),
            ..TelemetrySnapshot::default()
        };

        let body = current_json("http://dvr", &telemetry, &DemuxStatsSnapshot::default());

        assert!(body.contains("\"health\""));
        assert!(body.contains("\"status\": \"warning\""));
        assert!(body.contains("\"recording:No\""));
    }
}
