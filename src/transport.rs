//! Live monitor.cgi transport and child-process lifecycle.

use std::io::{self, BufReader, Read};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use crate::cli::Config;
use crate::demux::Demuxer;

const POLL_INTERVAL: Duration = Duration::from_millis(100);
const MAX_RETRIES: u32 = 5;
const MAX_BACKOFF: Duration = Duration::from_secs(30);

/// Owns a live transport child and guarantees kill/reap on every error path.
pub struct ChildGuard(Option<Child>);

impl ChildGuard {
    pub fn new(child: Child) -> Self {
        Self(Some(child))
    }

    pub fn child_mut(&mut self) -> &mut Child {
        self.0.as_mut().expect("child guard is armed")
    }

    fn terminate_and_wait(&mut self) -> io::Result<ExitStatus> {
        if self.child_mut().try_wait()?.is_none() {
            let _ = self.child_mut().kill();
        }
        self.child_mut().wait()
    }

    pub fn disarm(mut self) -> Option<Child> {
        self.0.take()
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(child) = self.0.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn spawn_curl(
    url: &str,
    user: Option<&str>,
    password: Option<&str>,
    stall_seconds: Option<u64>,
    max_time: Option<Duration>,
) -> io::Result<Child> {
    let mut cmd = Command::new("curl");
    cmd.arg("-sS")
        .arg("--fail")
        .arg("--connect-timeout")
        .arg("5");
    if let (Some(user), Some(password)) = (user, password) {
        cmd.arg("--digest")
            .arg("-u")
            .arg(format!("{user}:{password}"));
    }
    if let Some(seconds) = stall_seconds {
        cmd.arg("--speed-limit")
            .arg("1")
            .arg("--speed-time")
            .arg(seconds.to_string());
    }
    if let Some(limit) = max_time {
        cmd.arg("--max-time")
            .arg(format!("{:.3}", limit.as_secs_f64().max(0.1)));
    }
    cmd.arg(url).stdout(Stdio::piped()).stderr(Stdio::inherit());
    cmd.spawn()
}

fn interruptible_backoff(start: Instant, duration: Option<Duration>, delay: Duration) -> bool {
    let deadline = Instant::now() + delay;
    loop {
        if duration
            .map(|limit| start.elapsed() >= limit)
            .unwrap_or(false)
        {
            return false;
        }
        let now = Instant::now();
        if now >= deadline {
            return true;
        }
        let mut wait = (deadline - now).min(Duration::from_millis(100));
        if let Some(limit) = duration {
            wait = wait.min(limit.saturating_sub(start.elapsed()));
        }
        if wait.is_zero() {
            return false;
        }
        thread::sleep(wait);
    }
}

/// Read a live monitor.cgi stream, restarting only recoverable transport failures.
pub(crate) fn run_url_mode(cfg: &Config, demuxer: &mut Demuxer) -> Result<(), String> {
    run_url_mode_with_backoff(cfg, demuxer, interruptible_backoff)
}

fn run_url_mode_with_backoff(
    cfg: &Config,
    demuxer: &mut Demuxer,
    backoff: fn(Instant, Option<Duration>, Duration) -> bool,
) -> Result<(), String> {
    let start = Instant::now();
    let duration = (cfg.duration_secs > 0).then_some(Duration::from_secs(cfg.duration_secs));
    let mut retries = 0_u32;

    loop {
        if duration
            .map(|limit| start.elapsed() >= limit)
            .unwrap_or(false)
        {
            return Ok(());
        }

        let remaining = duration.map(|limit| limit.saturating_sub(start.elapsed()));
        let child = spawn_curl(
            cfg.url.as_ref().expect("url set"),
            cfg.user.as_deref(),
            cfg.password.as_deref(),
            cfg.restart_on_stall.then_some(cfg.packet_stall_seconds),
            remaining,
        )
        .map_err(|e| format!("failed to start curl: {e}"))?;
        let mut guard = ChildGuard::new(child);
        let stdout = guard
            .child_mut()
            .stdout
            .take()
            .ok_or("failed to capture curl stdout")?;
        let chunk_size = cfg.chunk_size;
        let (tx, rx) = mpsc::sync_channel::<io::Result<Vec<u8>>>(8);
        let reader = thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut chunk = vec![0_u8; chunk_size];
            loop {
                match reader.read(&mut chunk) {
                    Ok(0) => {
                        let _ = tx.send(Ok(Vec::new()));
                        break;
                    }
                    Ok(n) => {
                        if tx.send(Ok(chunk[..n].to_vec())).is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(Err(e));
                        break;
                    }
                }
            }
        });

        let mut last_valid_packet = Instant::now();
        let mut saw_valid_packet = false;
        let mut stopped_for_stall = false;
        let mut duration_expired = false;
        let mut read_error = None;
        let mut demux_error = None;
        loop {
            let mut wait_for = POLL_INTERVAL;
            if let Some(limit) = duration {
                let remaining = limit.saturating_sub(start.elapsed());
                if remaining.is_zero() {
                    duration_expired = true;
                    break;
                }
                wait_for = wait_for.min(remaining);
            }
            if cfg.restart_on_stall {
                wait_for = wait_for.min(
                    Duration::from_secs(cfg.packet_stall_seconds)
                        .saturating_sub(last_valid_packet.elapsed()),
                );
            }
            match rx.recv_timeout(wait_for.max(Duration::from_millis(1))) {
                Ok(Ok(chunk)) if chunk.is_empty() => break,
                Ok(Ok(chunk)) => {
                    let before = demuxer.stats.packets_valid;
                    if let Err(e) = demuxer.feed(&chunk) {
                        demux_error = Some(format!("demux feed error: {e}"));
                        break;
                    }
                    if demuxer.stats.packets_valid > before {
                        last_valid_packet = Instant::now();
                        saw_valid_packet = true;
                    }
                    // A noisy stream can keep producing readable chunks forever. Check the
                    // valid-packet deadline after every chunk, not only on recv timeouts.
                    if cfg.restart_on_stall
                        && last_valid_packet.elapsed()
                            >= Duration::from_secs(cfg.packet_stall_seconds)
                    {
                        stopped_for_stall = true;
                        break;
                    }
                }
                Ok(Err(e)) => {
                    read_error = Some(format!("read error from curl stream: {e}"));
                    break;
                }
                Err(RecvTimeoutError::Timeout) => {
                    if duration
                        .map(|limit| start.elapsed() >= limit)
                        .unwrap_or(false)
                    {
                        duration_expired = true;
                        break;
                    }
                    if cfg.restart_on_stall
                        && last_valid_packet.elapsed()
                            >= Duration::from_secs(cfg.packet_stall_seconds)
                    {
                        stopped_for_stall = true;
                        break;
                    }
                }
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }

        // Kill before dropping the receiver so the blocked reader wakes and can join.
        let should_terminate =
            duration_expired || stopped_for_stall || read_error.is_some() || demux_error.is_some();
        if should_terminate {
            let _ = guard.terminate_and_wait();
        }
        let status = match guard.child_mut().try_wait() {
            Ok(Some(status)) => status,
            Ok(None) => guard
                .child_mut()
                .wait()
                .map_err(|e| format!("failed to wait for curl: {e}"))?,
            Err(e) => return Err(format!("failed to poll curl: {e}")),
        };
        drop(rx);
        let _ = reader.join();
        let _ = guard.disarm();
        demuxer.reset_incomplete();
        if let Some(error) = demux_error {
            return Err(error);
        }
        if saw_valid_packet {
            // Bound consecutive transport failures while allowing a healthy stream to
            // recover indefinitely after a later disconnect.
            retries = 0;
        }

        if let Some(error) = read_error {
            if !cfg.restart_on_stall || retries >= MAX_RETRIES {
                return Err(error);
            }
        }
        if duration_expired
            || duration
                .map(|limit| start.elapsed() >= limit)
                .unwrap_or(false)
        {
            return Ok(());
        }
        if status.success() && !cfg.restart_on_stall {
            return Ok(());
        }
        if !status.success() {
            let code = status.code();
            if code == Some(3) || code == Some(22) {
                return Err(format!("curl failed with {status}"));
            }
            if !cfg.restart_on_stall {
                return Err(format!("curl failed with {status}"));
            }
        }
        if !cfg.restart_on_stall || retries >= MAX_RETRIES {
            return if status.success() {
                Err(format!(
                    "curl exited successfully without a valid packet after {MAX_RETRIES} retries"
                ))
            } else {
                Err(format!("curl failed with {status}"))
            };
        }
        let delay = Duration::from_secs(1_u64 << retries.min(4)).min(MAX_BACKOFF);
        retries += 1;
        if cfg.verbose {
            eprintln!("[monitor-restart] curl exited with {status}; retry {retries}/{MAX_RETRIES}");
        }
        if !backoff(start, duration, delay) {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demux::Demuxer;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::sync::Mutex;
    use std::time::{SystemTime, UNIX_EPOCH};

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock")
                .as_nanos();
            let path = std::env::temp_dir().join(format!("pdvr_transport_{name}_{stamp}"));
            fs::create_dir_all(&path).expect("temp dir");
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn config(dir: &TempDir, duration_secs: u64, restart_on_stall: bool) -> Config {
        Config {
            input_file: None,
            url: Some("http://fake/monitor.cgi".to_string()),
            user: None,
            password: None,
            out_dir: dir.0.join("out"),
            pipe_dir: None,
            no_recordings: true,
            prefix: "ch".to_string(),
            max_channels: 1,
            duration_secs,
            chunk_size: 32,
            telemetry_dir: None,
            telemetry_status_seconds: 1,
            telemetry_interval_seconds: 1,
            telemetry_info_interval_seconds: 1,
            health_enabled: true,
            health_check_interval_seconds: 1,
            packet_stall_seconds: 1,
            restart_on_stall,
            verbose: false,
        }
    }

    fn fake_curl(dir: &TempDir, body: &str) -> PathBuf {
        let path = dir.0.join("curl");
        fs::write(&path, body).expect("fake curl");
        let mut permissions = fs::metadata(&path).expect("metadata").permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&path, permissions).expect("permissions");
        path
    }

    fn fake_packet_script(payload_len: usize) -> String {
        format!(
            "#!/bin/sh\nexec python3 - <<'PY'\nimport sys\npayload = bytearray({payload_len})\npayload[:4] = b'\\x00\\x00\\x00\\x01'\npayload[4] = 0x65\npkt = bytearray(56) + payload\npkt[:4] = b'H26C'\npkt[4:8] = len(pkt).to_bytes(4, 'little')\nsys.stdout.buffer.write(pkt)\nPY\n"
        )
    }

    fn with_fake_path(dir: &TempDir, test: impl FnOnce()) {
        let _lock = ENV_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let old = std::env::var_os("PATH");
        let path = format!("{}:/usr/bin:/bin", dir.0.display());
        std::env::set_var("PATH", path);
        test();
        if let Some(old) = old {
            std::env::set_var("PATH", old);
        } else {
            std::env::remove_var("PATH");
        }
    }

    #[test]
    fn http_failures_are_not_retried() {
        let dir = TempDir::new("http_fail");
        fake_curl(&dir, "#!/bin/sh\nexit 22\n");
        with_fake_path(&dir, || {
            let cfg = config(&dir, 0, true);
            let mut demux =
                Demuxer::new(cfg.out_dir.clone(), None, true, "ch".into(), 1, false, None);
            let error = run_url_mode(&cfg, &mut demux).expect_err("HTTP failure must fail fast");
            assert!(error.contains("curl failed"));
        });
    }

    #[test]
    fn silent_curl_is_stopped_by_duration() {
        let dir = TempDir::new("silent");
        fake_curl(&dir, "#!/bin/sh\nexec sleep 10\n");
        with_fake_path(&dir, || {
            let cfg = config(&dir, 1, false);
            let mut demux =
                Demuxer::new(cfg.out_dir.clone(), None, true, "ch".into(), 1, false, None);
            let started = Instant::now();
            run_url_mode(&cfg, &mut demux).expect("duration should stop silent curl");
            assert!(started.elapsed() < Duration::from_secs(4));
        });
    }

    #[test]
    fn curl_stall_timeout_is_only_enabled_for_recovery() {
        let dir = TempDir::new("curl_args");
        let args_path = dir.0.join("args");
        fake_curl(
            &dir,
            &format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\n",
                args_path.display()
            ),
        );
        with_fake_path(&dir, || {
            let cfg = config(&dir, 0, false);
            let mut demux =
                Demuxer::new(cfg.out_dir.clone(), None, true, "ch".into(), 1, false, None);
            run_url_mode(&cfg, &mut demux).expect("curl should exit cleanly");
        });
        let args = fs::read_to_string(args_path).expect("curl args");
        assert!(!args
            .lines()
            .any(|arg| arg == "--speed-limit" || arg == "--speed-time"));
    }

    #[test]
    fn recording_error_is_returned_without_reconnecting() {
        let dir = TempDir::new("recording_error");
        let out_dir = dir.0.join("out");
        fs::create_dir_all(&out_dir).expect("out dir");
        fs::create_dir(out_dir.join("ch1.h264")).expect("create failing output path");
        let counter = dir.0.join("count");
        let script = fake_packet_script(32 * 1024).replacen(
            "#!/bin/sh\n",
            &format!(
                "#!/bin/sh\nn=0; test -f '{}' && n=$(cat '{}'); n=$((n+1)); printf '%s' \"$n\" > '{}'\n",
                counter.display(),
                counter.display(),
                counter.display()
            ),
            1,
        );
        fake_curl(&dir, &script);
        with_fake_path(&dir, || {
            let mut cfg = config(&dir, 2, true);
            cfg.out_dir.clone_from(&out_dir);
            cfg.no_recordings = false;
            let mut demux = Demuxer::new(
                cfg.out_dir.clone(),
                None,
                false,
                "ch".into(),
                1,
                false,
                None,
            );
            let error = run_url_mode(&cfg, &mut demux).expect_err("recording error must fail");
            assert!(error.contains("demux feed error"), "{error}");
        });
        assert_eq!(fs::read_to_string(counter).expect("curl count"), "1");
    }

    fn no_backoff(_: Instant, _: Option<Duration>, _: Duration) -> bool {
        true
    }

    #[test]
    fn successful_empty_attempts_fail_after_retry_budget() {
        let dir = TempDir::new("empty_retries");
        let counter = dir.0.join("count");
        fake_curl(
            &dir,
            &format!(
                "#!/bin/sh\nn=0; test -f '{}' && n=$(cat '{}'); n=$((n+1)); printf '%s' \"$n\" > '{}'\nexit 0\n",
                counter.display(),
                counter.display(),
                counter.display()
            ),
        );
        with_fake_path(&dir, || {
            let cfg = config(&dir, 0, true);
            let mut demux =
                Demuxer::new(cfg.out_dir.clone(), None, true, "ch".into(), 1, false, None);
            let error = run_url_mode_with_backoff(&cfg, &mut demux, no_backoff)
                .expect_err("empty successful attempts must exhaust retries");
            assert!(error.contains("without a valid packet"), "{error}");
        });
        assert_eq!(fs::read_to_string(counter).expect("curl count"), "6");
    }

    #[test]
    fn reconnect_discards_partial_packet_state() {
        let dir = TempDir::new("partial");
        let counter = dir.0.join("count");
        let script = format!(
            "#!/bin/sh\nn=0; test -f '{}' && n=$(cat '{}'); n=$((n+1)); printf '%s' \"$n\" > '{}'\nexec python3 - \"$n\" <<'PY'\nimport sys, time\nn=int(sys.argv[1]); packet=bytearray(63); packet[:4]=b'H26C'; packet[4:8]=(63).to_bytes(4,'little'); packet[56:]=b'\\x00\\x00\\x00\\x01\\x65\\x10\\x11'; sys.stdout.buffer.write(packet[:6] if n == 1 else packet); sys.stdout.flush(); n > 1 and time.sleep(10)\nPY\n",
            counter.display(),
            counter.display(),
            counter.display()
        );
        fake_curl(&dir, &script);
        with_fake_path(&dir, || {
            let cfg = config(&dir, 4, true);
            let mut demux =
                Demuxer::new(cfg.out_dir.clone(), None, true, "ch".into(), 1, false, None);
            run_url_mode(&cfg, &mut demux).expect("duration should end after reconnect");
            assert!(
                demux.stats.packets_valid > 0,
                "count={:?}",
                fs::read_to_string(&counter)
            );
            assert_eq!(demux.stats.packets_total, demux.stats.packets_valid);
        });
    }
}
