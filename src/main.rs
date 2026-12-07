mod cli;
mod demux;
mod telemetry;
mod transport;

use cli::{parse_args, print_usage, Config, ParseOutcome};
use demux::Demuxer;
use std::fs::{self, File};
use std::io::{self, BufReader, Read};
use std::sync::{Arc, Mutex};

// This binary handles one narrow job:
// - read a PDVR byte stream from a saved file or live `monitor.cgi` response
// - resynchronize on `H26C` packet boundaries even when chunks split packets
// - extract the embedded H.264 Annex B payload from each packet
// - write per-channel `.h264` files and optionally mirror the same bytes to FIFOs
//
// The implementation is intentionally lightweight: a single in-memory packet buffer,
// on-demand file handles per channel, and `curl` for live HTTP transport.

fn base_url_from_monitor_url(url: &str) -> Option<String> {
    let scheme_end = url.find("://")?;
    let after_scheme = scheme_end + 3;
    let path_start = url[after_scheme..]
        .find('/')
        .map(|idx| after_scheme + idx)
        .unwrap_or(url.len());
    Some(url[..path_start].to_string())
}

/// Replay a saved PDVR stream file through the incremental demuxer using a fixed-size read
/// buffer. The chunk size is configurable so tests can exercise split-packet behavior.
fn run_file_mode(cfg: &Config, demuxer: &mut Demuxer) -> io::Result<()> {
    let path = cfg.input_file.as_ref().expect("input file set");
    let file = File::open(path)?;
    let mut reader = BufReader::new(file);
    let mut chunk = vec![0_u8; cfg.chunk_size];

    loop {
        let n = reader.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        demuxer.feed(&chunk[..n])?;
    }
    Ok(())
}

/// CLI entrypoint:
/// - parse arguments
/// - prepare output directories
/// - choose file or URL input mode
/// - flush outputs and print a compact summary
fn main() {
    let cfg = match parse_args() {
        Ok(ParseOutcome::Help) => {
            print_usage();
            std::process::exit(0);
        }
        Ok(ParseOutcome::Config(c)) => *c,
        Err(e) => {
            eprintln!("argument error: {e}");
            print_usage();
            std::process::exit(2);
        }
    };

    if !cfg.no_recordings {
        if let Err(e) = fs::create_dir_all(&cfg.out_dir) {
            eprintln!("failed to create output dir {}: {e}", cfg.out_dir.display());
            std::process::exit(2);
        }
    }

    let shared_stats = Arc::new(Mutex::new(telemetry::DemuxStatsSnapshot::default()));
    let shared_telemetry = Arc::new(Mutex::new(telemetry::TelemetrySnapshot::default()));
    let telemetry_worker = match (&cfg.telemetry_dir, &cfg.url) {
        (Some(telemetry_dir), Some(url)) => match base_url_from_monitor_url(url) {
            Some(base_url) => match telemetry::start_worker(
                telemetry::TelemetryConfig {
                    base_url,
                    user: cfg.user.clone(),
                    password: cfg.password.clone(),
                    telemetry_dir: telemetry_dir.clone(),
                    status_seconds: cfg.telemetry_status_seconds,
                    status_interval_seconds: cfg.telemetry_interval_seconds,
                    info_interval_seconds: cfg.telemetry_info_interval_seconds,
                    health_enabled: cfg.health_enabled,
                    health_check_interval_seconds: cfg.health_check_interval_seconds,
                    packet_stall_seconds: cfg.packet_stall_seconds,
                    shared_telemetry: Some(Arc::clone(&shared_telemetry)),
                },
                Arc::clone(&shared_stats),
            ) {
                Ok(worker) => Some(worker),
                Err(e) => {
                    eprintln!("telemetry disabled: {e}");
                    None
                }
            },
            None => {
                eprintln!("telemetry disabled: failed to derive base URL from {url}");
                None
            }
        },
        (Some(_), None) => {
            eprintln!("telemetry disabled: --telemetry-dir requires --url mode");
            None
        }
        _ => None,
    };

    let mut demuxer = Demuxer::new(
        cfg.out_dir.clone(),
        cfg.pipe_dir.clone(),
        cfg.no_recordings,
        cfg.prefix.clone(),
        cfg.max_channels,
        cfg.verbose,
        telemetry_worker.as_ref().map(|_| Arc::clone(&shared_stats)),
    );

    let run_result = if cfg.input_file.is_some() {
        run_file_mode(&cfg, &mut demuxer).map_err(|e| format!("file mode error: {e}"))
    } else {
        transport::run_url_mode(&cfg, &mut demuxer)
    };

    let flush_error = demuxer.flush_all().err();

    if let Some(worker) = telemetry_worker {
        worker.stop();
    }

    if let Some(e) = flush_error {
        eprintln!("flush error: {e}");
        if run_result.is_ok() {
            std::process::exit(2);
        }
    }
    if let Err(e) = run_result {
        eprintln!("{e}");
        std::process::exit(2);
    }

    println!(
        "done packets_total={} packets_written={} bytes_in={} bytes_video={}",
        demuxer.stats.packets_total,
        demuxer.stats.packets_written,
        demuxer.stats.bytes_in,
        demuxer.stats.bytes_video
    );
}

#[cfg(test)]
#[cfg(test)]
mod tests;
