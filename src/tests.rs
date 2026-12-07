use super::*;
use crate::cli::parse_args_from;
use crate::demux::{find_magic, find_start_code, DEFAULT_CHUNK, HEADER_SIZE, MAGIC};
use std::env;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::path::PathBuf;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// Minimal temp-dir helper so tests can stay hermetic without external crates.
struct TestDir {
    path: PathBuf,
}

impl TestDir {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let path = env::temp_dir().join(format!(
            "pdvr_demux_rs_test_{}_{}_{}",
            tag,
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn read_all(path: &Path) -> Vec<u8> {
    let mut file = File::open(path).expect("open output file");
    let mut data = Vec::new();
    file.read_to_end(&mut data).expect("read output file");
    data
}

fn make_fifo(path: &Path) {
    let raw = std::ffi::CString::new(path.to_string_lossy().as_bytes()).expect("fifo path");
    let result = unsafe { libc::mkfifo(raw.as_ptr(), 0o600) };
    assert_eq!(result, 0, "mkfifo {}", path.display());
}

/// Build a synthetic H26C packet with just enough header structure for the demuxer tests.
fn make_packet(channel_index: u8, payload: &[u8]) -> Vec<u8> {
    let mut pkt = vec![0_u8; HEADER_SIZE + payload.len()];
    pkt[0..4].copy_from_slice(MAGIC);
    let len = pkt.len() as u32;
    pkt[4..8].copy_from_slice(&len.to_le_bytes());
    pkt[16] = channel_index;
    pkt[HEADER_SIZE..].copy_from_slice(payload);
    pkt
}

#[test]
fn find_magic_returns_expected_index() {
    let data = b"ABCH26Crest";
    assert_eq!(find_magic(data), Some(3));
    assert_eq!(find_magic(b"xxxx"), None);
}

#[test]
fn find_start_code_detects_3_and_4_byte_prefixes() {
    assert_eq!(find_start_code(&[9, 0, 0, 0, 1, 0x67]), Some(1));
    assert_eq!(find_start_code(&[9, 0, 0, 1, 0x67]), Some(1));
    assert_eq!(find_start_code(&[1, 2, 3, 4]), None);
}

#[test]
fn parse_args_url_mode_defaults() {
    let args = vec![
        "--url",
        "http://dvr/monitor.cgi?Channel=00FF",
        "--out-dir",
        "/tmp/out",
    ];
    let parsed = parse_args_from(args).expect("parse ok");

    match parsed {
        ParseOutcome::Config(cfg) => {
            assert_eq!(
                cfg.url.as_deref(),
                Some("http://dvr/monitor.cgi?Channel=00FF")
            );
            assert!(cfg.input_file.is_none());
            assert!(cfg.pipe_dir.is_none());
            assert_eq!(cfg.prefix, "ch");
            assert_eq!(cfg.max_channels, 16);
            assert_eq!(cfg.chunk_size, DEFAULT_CHUNK);
            assert!(cfg.health_enabled);
            assert_eq!(cfg.health_check_interval_seconds, 30);
            assert_eq!(cfg.packet_stall_seconds, 15);
            assert!(!cfg.restart_on_stall);
            assert!(!cfg.verbose);
        }
        ParseOutcome::Help => panic!("unexpected help"),
    }
}

#[test]
fn parse_args_file_mode_custom_values() {
    let args = vec![
        "--input-file",
        "/tmp/in.bin",
        "--out-dir",
        "/tmp/out",
        "--prefix",
        "cam",
        "--max-channels",
        "8",
        "--duration",
        "30",
        "--chunk-size",
        "4096",
        "--verbose",
    ];
    let parsed = parse_args_from(args).expect("parse ok");

    match parsed {
        ParseOutcome::Config(cfg) => {
            assert_eq!(cfg.input_file, Some(PathBuf::from("/tmp/in.bin")));
            assert!(cfg.url.is_none());
            assert!(cfg.pipe_dir.is_none());
            assert_eq!(cfg.prefix, "cam");
            assert_eq!(cfg.max_channels, 8);
            assert_eq!(cfg.duration_secs, 30);
            assert_eq!(cfg.chunk_size, 4096);
            assert!(cfg.verbose);
        }
        ParseOutcome::Help => panic!("unexpected help"),
    }
}

#[test]
fn parse_args_help() {
    let args = vec!["--help"];
    let parsed = parse_args_from(args).expect("parse ok");
    assert!(matches!(parsed, ParseOutcome::Help));
}

#[test]
fn parse_args_accepts_pipe_dir() {
    let args = vec![
        "--url",
        "http://dvr/monitor.cgi?Channel=00FF",
        "--out-dir",
        "/tmp/out",
        "--pipe-dir",
        "/tmp/pipes",
    ];
    let parsed = parse_args_from(args).expect("parse ok");
    match parsed {
        ParseOutcome::Config(cfg) => {
            assert_eq!(cfg.pipe_dir, Some(PathBuf::from("/tmp/pipes")));
        }
        ParseOutcome::Help => panic!("unexpected help"),
    }
}

#[test]
fn parse_args_accepts_telemetry_options() {
    let args = vec![
        "--url",
        "http://dvr/monitor.cgi?Channel=00FF",
        "--out-dir",
        "/tmp/out",
        "--telemetry-dir",
        "/tmp/telemetry",
        "--telemetry-status-seconds",
        "4",
        "--telemetry-interval-seconds",
        "6",
        "--telemetry-info-interval-seconds",
        "700",
        "--health-disabled",
        "--health-check-interval-seconds",
        "40",
        "--packet-stall-seconds",
        "20",
        "--restart-on-stall",
    ];
    let parsed = parse_args_from(args).expect("parse ok");
    match parsed {
        ParseOutcome::Config(cfg) => {
            assert_eq!(cfg.telemetry_dir, Some(PathBuf::from("/tmp/telemetry")));
            assert_eq!(cfg.telemetry_status_seconds, 4);
            assert_eq!(cfg.telemetry_interval_seconds, 6);
            assert_eq!(cfg.telemetry_info_interval_seconds, 700);
            assert!(!cfg.health_enabled);
            assert_eq!(cfg.health_check_interval_seconds, 40);
            assert_eq!(cfg.packet_stall_seconds, 20);
            assert!(cfg.restart_on_stall);
        }
        ParseOutcome::Help => panic!("unexpected help"),
    }
}

#[test]
fn parse_args_rejects_invalid_combinations_and_values() {
    assert!(parse_args_from(vec!["--out-dir", "/tmp/out"]).is_err());
    assert!(parse_args_from(vec![
        "--input-file",
        "/tmp/in",
        "--url",
        "http://x",
        "--out-dir",
        "/tmp/out"
    ])
    .is_err());
    assert!(parse_args_from(vec![
        "--url",
        "http://x",
        "--out-dir",
        "/tmp/out",
        "--max-channels",
        "0"
    ])
    .is_err());
    assert!(parse_args_from(vec![
        "--url",
        "http://x",
        "--out-dir",
        "/tmp/out",
        "--chunk-size",
        "0"
    ])
    .is_err());
    assert!(parse_args_from(vec![
        "--url",
        "http://x",
        "--out-dir",
        "/tmp/out",
        "--telemetry-status-seconds",
        "0"
    ])
    .is_err());
    assert!(parse_args_from(vec![
        "--url",
        "http://x",
        "--out-dir",
        "/tmp/out",
        "--packet-stall-seconds",
        "0"
    ])
    .is_err());
    assert!(parse_args_from(vec![
        "--url",
        "http://x",
        "--out-dir",
        "/tmp/out",
        "--bogus"
    ])
    .is_err());
}

#[test]
fn base_url_from_monitor_url_keeps_scheme_and_host() {
    assert_eq!(
        base_url_from_monitor_url("http://dvr.example.lan/monitor.cgi?Channel=003F").as_deref(),
        Some("http://dvr.example.lan")
    );
    assert_eq!(base_url_from_monitor_url("not-a-url"), None);
}

#[test]
fn demux_writes_single_channel_packet() {
    let td = TestDir::new("single");
    let mut demux = Demuxer::new(
        td.path.clone(),
        None,
        false,
        "ch".to_string(),
        8,
        false,
        None,
    );

    let payload = [0, 0, 0, 1, 0x67, 0x42, 0, 0, 0, 1, 0x65, 0x88, 0x01];
    let pkt = make_packet(0, &payload);
    demux.feed(&pkt).expect("feed");
    demux.flush_all().expect("flush");

    let out = read_all(&td.path.join("ch1.h264"));
    assert_eq!(out, payload);
    assert_eq!(demux.stats.packets_total, 1);
    assert_eq!(demux.stats.packets_written, 1);
}

#[test]
fn demux_does_not_claim_delivery_when_outputs_are_disabled() {
    let td = TestDir::new("no_outputs");
    let mut demux = Demuxer::new(
        td.path.clone(),
        None,
        true,
        "ch".to_string(),
        8,
        false,
        None,
    );
    let payload = [0, 0, 0, 1, 0x65, 0x10, 0x11];
    demux.feed(&make_packet(0, &payload)).expect("feed");
    assert_eq!(demux.stats.packets_total, 1);
    assert_eq!(demux.stats.packets_parsed, 1);
    assert_eq!(demux.stats.packets_written, 0);
    assert_eq!(demux.stats.packets_recorded, 0);
    assert_eq!(demux.stats.packets_fifo_delivered, 0);
}

#[test]
fn demux_publishes_shared_channel_stats() {
    let td = TestDir::new("shared_stats");
    let shared = Arc::new(Mutex::new(telemetry::DemuxStatsSnapshot::default()));
    let mut demux = Demuxer::new(
        td.path.clone(),
        None,
        false,
        "ch".to_string(),
        8,
        false,
        Some(Arc::clone(&shared)),
    );

    let payload = [0, 0, 0, 1, 0x65, 0x10, 0x11];
    let pkt = make_packet(0, &payload);
    demux.feed(&pkt).expect("feed");

    let snapshot = shared.lock().expect("shared stats").clone();
    assert_eq!(snapshot.packets_total, 1);
    assert_eq!(snapshot.packets_written, 1);
    assert_eq!(snapshot.bytes_video, payload.len() as u64);
    let ch1 = snapshot.channels.get(&1).expect("ch1 stats");
    assert_eq!(ch1.packets_written, 1);
    assert_eq!(ch1.bytes_video, payload.len() as u64);
    assert!(ch1.last_packet_at.is_some());
}

#[test]
fn demux_filters_channels_above_limit() {
    let td = TestDir::new("filter");
    let mut demux = Demuxer::new(
        td.path.clone(),
        None,
        false,
        "ch".to_string(),
        2,
        false,
        None,
    );

    let payload = [0, 0, 0, 1, 0x65, 0xAA];
    let pkt_ch3 = make_packet(2, &payload);
    demux.feed(&pkt_ch3).expect("feed");
    demux.flush_all().expect("flush");

    assert!(!td.path.join("ch3.h264").exists());
    assert_eq!(demux.stats.packets_total, 1);
    assert_eq!(demux.stats.packets_written, 0);
}

#[test]
fn demux_skips_payload_without_start_code() {
    let td = TestDir::new("nostart");
    let mut demux = Demuxer::new(
        td.path.clone(),
        None,
        false,
        "ch".to_string(),
        8,
        false,
        None,
    );

    let pkt = make_packet(0, b"not_h264");
    demux.feed(&pkt).expect("feed");
    demux.flush_all().expect("flush");

    assert!(!td.path.join("ch1.h264").exists());
    assert_eq!(demux.stats.packets_total, 1);
    assert_eq!(demux.stats.packets_written, 0);
}

#[test]
fn demux_trims_payload_before_start_code() {
    let td = TestDir::new("trim");
    let mut demux = Demuxer::new(
        td.path.clone(),
        None,
        false,
        "ch".to_string(),
        8,
        false,
        None,
    );

    let payload = [0x99, 0x88, 0x77, 0, 0, 0, 1, 0x67, 0x42, 0x00];
    let pkt = make_packet(0, &payload);
    demux.feed(&pkt).expect("feed");
    demux.flush_all().expect("flush");

    let out = read_all(&td.path.join("ch1.h264"));
    assert_eq!(out, [0, 0, 0, 1, 0x67, 0x42, 0x00]);
}

#[test]
fn demux_handles_noise_and_partial_chunks() {
    let td = TestDir::new("chunks");
    let mut demux = Demuxer::new(
        td.path.clone(),
        None,
        false,
        "ch".to_string(),
        8,
        false,
        None,
    );

    let payload1 = [0, 0, 0, 1, 0x67, 0x42, 0x00, 0, 0, 0, 1, 0x65, 0x01];
    let payload2 = [0, 0, 1, 0x41, 0x9a, 0xbc];
    let pkt1 = make_packet(0, &payload1);
    let pkt2 = make_packet(1, &payload2);

    let mut stream = vec![0xDE, 0xAD, 0xBE, 0xEF, 0xAA];
    stream.extend_from_slice(&pkt1);
    stream.extend_from_slice(&[0x11, 0x22, 0x33]);
    stream.extend_from_slice(&pkt2);

    for chunk in stream.chunks(7) {
        demux.feed(chunk).expect("feed");
    }
    demux.flush_all().expect("flush");

    let ch1 = read_all(&td.path.join("ch1.h264"));
    let ch2 = read_all(&td.path.join("ch2.h264"));
    assert_eq!(ch1, payload1);
    assert_eq!(ch2, payload2);
    assert_eq!(demux.stats.packets_total, 2);
    assert_eq!(demux.stats.packets_written, 2);
}

#[test]
fn demux_recovers_from_invalid_length_and_resyncs() {
    let td = TestDir::new("resync");
    let mut demux = Demuxer::new(
        td.path.clone(),
        None,
        false,
        "ch".to_string(),
        8,
        false,
        None,
    );

    let mut bad = b"H26C".to_vec();
    bad.extend_from_slice(&0xFFFF_FFFF_u32.to_le_bytes());
    bad.extend_from_slice(&[0x00; 10]);

    let payload = [0, 0, 0, 1, 0x65, 0xAB, 0xCD];
    let good = make_packet(0, &payload);

    let mut stream = bad;
    stream.extend_from_slice(&[0x99, 0x88]);
    stream.extend_from_slice(&good);

    demux.feed(&stream).expect("feed");
    demux.flush_all().expect("flush");

    let out = read_all(&td.path.join("ch1.h264"));
    assert_eq!(out, payload);
    assert_eq!(demux.stats.packets_total, 1);
    assert_eq!(demux.stats.packets_written, 1);
}

#[test]
fn demux_resyncs_through_many_invalid_headers() {
    let td = TestDir::new("many_resync");
    let mut demux = Demuxer::new(
        td.path.clone(),
        None,
        false,
        "ch".to_string(),
        8,
        false,
        None,
    );

    let mut stream = Vec::with_capacity(10_000 * 8 + 64);
    for _ in 0..10_000 {
        stream.extend_from_slice(b"H26C");
        stream.extend_from_slice(&1_u32.to_le_bytes());
    }
    let payload = [0, 0, 0, 1, 0x65, 0xAB, 0xCD];
    stream.extend_from_slice(&make_packet(0, &payload));

    demux.feed(&stream).expect("feed");
    demux.flush_all().expect("flush");

    assert_eq!(read_all(&td.path.join("ch1.h264")), payload);
    assert_eq!(demux.stats.packets_total, 1);
    assert_eq!(demux.stats.packets_written, 1);
}

#[test]
fn demux_throttles_shared_stats_until_forced_flush() {
    let td = TestDir::new("stats_throttle");
    let shared = Arc::new(Mutex::new(telemetry::DemuxStatsSnapshot::default()));
    let mut demux = Demuxer::new(
        td.path.clone(),
        None,
        true,
        "ch".to_string(),
        8,
        false,
        Some(Arc::clone(&shared)),
    );

    let payload = [0, 0, 0, 1, 0x65, 0x10, 0x11];
    demux.feed(&make_packet(0, &payload)).expect("first feed");
    demux.last_stats_publish_at = Some(Instant::now());
    demux.feed(&make_packet(0, &payload)).expect("second feed");

    let snapshot = shared.lock().expect("shared stats").clone();
    assert_eq!(snapshot.packets_total, 1);
    assert_eq!(demux.stats.packets_total, 2);

    demux.flush_all().expect("flush");
    let snapshot = shared.lock().expect("shared stats").clone();
    assert_eq!(snapshot.packets_total, 2);
}

#[test]
fn run_file_mode_end_to_end() {
    let td_in = TestDir::new("file_in");
    let td_out = TestDir::new("file_out");

    let payload1 = [0, 0, 0, 1, 0x65, 1, 2, 3];
    let payload2 = [0, 0, 1, 0x41, 4, 5, 6];
    let mut data = Vec::new();
    data.extend_from_slice(&make_packet(0, &payload1));
    data.extend_from_slice(&make_packet(1, &payload2));

    let input_path = td_in.path.join("input.bin");
    fs::write(&input_path, data).expect("write input");

    let cfg = Config {
        input_file: Some(input_path),
        url: None,
        user: None,
        password: None,
        out_dir: td_out.path.clone(),
        pipe_dir: None,
        no_recordings: false,
        prefix: "ch".to_string(),
        max_channels: 8,
        duration_secs: 0,
        chunk_size: 9,
        telemetry_dir: None,
        telemetry_status_seconds: 3,
        telemetry_interval_seconds: 5,
        telemetry_info_interval_seconds: 600,
        health_enabled: true,
        health_check_interval_seconds: 30,
        packet_stall_seconds: 15,
        restart_on_stall: false,
        verbose: false,
    };

    let mut demux = Demuxer::new(
        td_out.path.clone(),
        None,
        false,
        "ch".to_string(),
        8,
        false,
        None,
    );
    run_file_mode(&cfg, &mut demux).expect("run_file_mode");
    demux.flush_all().expect("flush");

    assert_eq!(read_all(&td_out.path.join("ch1.h264")), payload1);
    assert_eq!(read_all(&td_out.path.join("ch2.h264")), payload2);
    assert_eq!(demux.stats.packets_written, 2);
}

#[test]
fn demux_writes_to_pipe_dir_when_available() {
    let td_out = TestDir::new("pipe_out");
    let td_pipe = TestDir::new("pipe_dir");
    let pipe_file = td_pipe.path.join("ch1.h264");
    fs::write(&pipe_file, []).expect("create pipe target file");

    let mut demux = Demuxer::new(
        td_out.path.clone(),
        Some(td_pipe.path.clone()),
        false,
        "ch".to_string(),
        8,
        false,
        None,
    );
    let payload = [0, 0, 0, 1, 0x65, 0x10, 0x11];
    let pkt = make_packet(0, &payload);
    demux.feed(&pkt).expect("feed");
    demux.flush_all().expect("flush");

    assert_eq!(read_all(&td_out.path.join("ch1.h264")), payload);
    assert_eq!(read_all(&pipe_file), payload);
    assert_eq!(demux.stats.packets_written, 1);
    assert_eq!(demux.stats.packets_recorded, 1);
    assert_eq!(demux.stats.packets_fifo_delivered, 1);
}

#[test]
fn demux_backs_off_when_pipe_reader_is_unavailable() {
    let td_out = TestDir::new("pipe_retry_out");
    let td_pipe = TestDir::new("pipe_retry_dir");
    let mut demux = Demuxer::new(
        td_out.path.clone(),
        Some(td_pipe.path.clone()),
        true,
        "ch".to_string(),
        8,
        false,
        None,
    );
    let payload = [0, 0, 0, 1, 0x65, 0x10, 0x11];

    demux
        .feed(&make_packet(0, &payload))
        .expect("feed without pipe reader");

    assert!(demux.pipe_retry_after.contains_key(&1));
    assert!(!demux.pipe_writers.contains_key(&1));
}

#[cfg(target_os = "linux")]
#[test]
fn demux_reports_recording_flush_failure() {
    use std::os::unix::fs::symlink;

    let td = TestDir::new("flush_failure");
    symlink("/dev/full", td.path.join("ch1.h264")).expect("link /dev/full");
    let mut demux = Demuxer::new(
        td.path.clone(),
        None,
        false,
        "ch".to_string(),
        1,
        false,
        None,
    );
    let payload = [0, 0, 0, 1, 0x65, 0x10, 0x11];
    demux.feed(&make_packet(0, &payload)).expect("buffer write");
    assert!(demux.flush_all().is_err());
}

#[test]
fn demux_real_fifo_counts_delivery_drop_and_channel_isolation() {
    let td_out = TestDir::new("fifo_real_out");
    let td_pipe = TestDir::new("fifo_real_pipe");
    let fifo = td_pipe.path.join("ch1.h264");
    make_fifo(&fifo);
    let mut reader = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(&fifo)
        .expect("open fifo reader");
    let mut demux = Demuxer::new(
        td_out.path.clone(),
        Some(td_pipe.path.clone()),
        true,
        "ch".to_string(),
        2,
        false,
        None,
    );
    let payload = [0, 0, 0, 1, 0x65, 0x10, 0x11];
    let payload_two = [0, 0, 0, 1, 0x65, 0x20, 0x21];
    demux.feed(&make_packet(0, &payload)).expect("fifo write");
    demux
        .feed(&make_packet(0, &payload_two))
        .expect("second fifo write");
    let expected = [payload.as_slice(), payload_two.as_slice()].concat();
    let mut received = vec![0_u8; expected.len()];
    let mut received_len = 0;
    for _ in 0..20 {
        match reader.read(&mut received[received_len..]) {
            Ok(n) if n > 0 => {
                received_len += n;
                if received_len == expected.len() {
                    break;
                }
            }
            Ok(_) => {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Err(e) => panic!("fifo read: {e}"),
        }
    }
    assert_eq!(&received[..received_len], expected);
    assert_eq!(demux.stats.packets_fifo_delivered, 2);
    drop(reader);
    demux.feed(&make_packet(0, &payload)).expect("fifo drop");
    demux
        .feed(&make_packet(1, &payload))
        .expect("isolated missing fifo");
    assert!(demux.stats.packets_fifo_dropped >= 1);
    assert!(demux.stats.packets_fifo_delivered >= 2);
}

#[test]
fn demux_slow_fifo_reader_uses_bounded_queue() {
    let td_out = TestDir::new("fifo_slow_out");
    let td_pipe = TestDir::new("fifo_slow_pipe");
    let fifo = td_pipe.path.join("ch1.h264");
    make_fifo(&fifo);
    let reader = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(&fifo)
        .expect("open fifo reader");
    let mut demux = Demuxer::new(
        td_out.path.clone(),
        Some(td_pipe.path.clone()),
        true,
        "ch".to_string(),
        1,
        false,
        None,
    );
    let mut payload = vec![0_u8; 128 * 1024];
    payload[..4].copy_from_slice(&[0, 0, 0, 1]);
    payload[4] = 0x65;
    for _ in 0..40 {
        demux.feed(&make_packet(0, &payload)).expect("queue packet");
    }
    assert!(demux.stats.packets_fifo_dropped > 0);
    demux.flush_all().expect("flush pending fifo queue");
    let delivered = demux.stats.packets_fifo_delivered;
    let dropped = demux.stats.packets_fifo_dropped;
    assert_eq!(delivered + dropped, 40);
    demux.flush_all().expect("second flush is idempotent");
    assert_eq!(demux.stats.packets_fifo_delivered, delivered);
    assert_eq!(demux.stats.packets_fifo_dropped, dropped);
    drop(reader);
}

#[test]
fn demux_fifo_preserves_order_across_partial_writes() {
    let td_out = TestDir::new("fifo_order_out");
    let td_pipe = TestDir::new("fifo_order_pipe");
    let fifo = td_pipe.path.join("ch1.h264");
    make_fifo(&fifo);
    let mut reader = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(&fifo)
        .expect("open fifo reader");
    let mut demux = Demuxer::new(
        td_out.path.clone(),
        Some(td_pipe.path.clone()),
        true,
        "ch".to_string(),
        1,
        false,
        None,
    );
    let mut payload_one = vec![0x11_u8; 128 * 1024];
    payload_one[..5].copy_from_slice(&[0, 0, 0, 1, 0x65]);
    let mut payload_two = vec![0x22_u8; 128 * 1024];
    payload_two[..5].copy_from_slice(&[0, 0, 0, 1, 0x67]);
    let expected = [payload_one.as_slice(), payload_two.as_slice()].concat();

    demux
        .feed(&make_packet(0, &payload_one))
        .expect("first large fifo packet");
    demux
        .feed(&make_packet(0, &payload_two))
        .expect("second large fifo packet");

    let mut received = Vec::with_capacity(expected.len());
    let mut scratch = vec![0_u8; 64 * 1024];
    for _ in 0..300 {
        loop {
            match reader.read(&mut scratch) {
                Ok(n) if n > 0 => received.extend_from_slice(&scratch[..n]),
                Ok(_) => break,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(error) => panic!("fifo read: {error}"),
            }
        }
        if received.len() >= expected.len() {
            break;
        }
        demux
            .feed(&make_packet(0, &[0, 0, 0, 1, 0x61]))
            .expect("drain pending fifo packets");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(received.len() >= expected.len());
    assert_eq!(&received[..expected.len()], expected);
    drop(reader);
}
