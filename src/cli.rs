//! Command-line configuration parsing and help text.

use std::env;
use std::path::PathBuf;

use crate::demux::DEFAULT_CHUNK;

/// Parsed command-line configuration.
///
/// The tool has two mutually exclusive inputs:
/// - `input_file` for offline replay from a captured PDVR stream
/// - `url` for live reads from `monitor.cgi`
pub(crate) struct Config {
    pub(crate) input_file: Option<PathBuf>,
    pub(crate) url: Option<String>,
    pub(crate) user: Option<String>,
    pub(crate) password: Option<String>,
    pub(crate) out_dir: PathBuf,
    pub(crate) pipe_dir: Option<PathBuf>,
    pub(crate) no_recordings: bool,
    pub(crate) prefix: String,
    pub(crate) max_channels: u8,
    pub(crate) duration_secs: u64,
    pub(crate) chunk_size: usize,
    pub(crate) telemetry_dir: Option<PathBuf>,
    pub(crate) telemetry_status_seconds: u64,
    pub(crate) telemetry_interval_seconds: u64,
    pub(crate) telemetry_info_interval_seconds: u64,
    pub(crate) health_enabled: bool,
    pub(crate) health_check_interval_seconds: u64,
    pub(crate) packet_stall_seconds: u64,
    pub(crate) restart_on_stall: bool,
    pub(crate) verbose: bool,
}

pub(crate) enum ParseOutcome {
    Config(Box<Config>),
    Help,
}

pub(crate) fn parse_args() -> Result<ParseOutcome, String> {
    parse_args_from(env::args().skip(1))
}

/// Parse CLI arguments without pulling in an argument-parsing crate.
///
/// This keeps the binary dependency-free and also makes the parser easy to test directly.
pub(crate) fn parse_args_from<I, S>(args: I) -> Result<ParseOutcome, String>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut input_file: Option<PathBuf> = None;
    let mut url: Option<String> = None;
    let mut user: Option<String> = None;
    let mut password: Option<String> = None;
    let mut out_dir: Option<PathBuf> = None;
    let mut pipe_dir: Option<PathBuf> = None;
    let mut no_recordings = false;
    let mut prefix = "ch".to_string();
    let mut max_channels: u8 = 16;
    let mut duration_secs: u64 = 0;
    let mut chunk_size: usize = DEFAULT_CHUNK;
    let mut telemetry_dir: Option<PathBuf> = None;
    let mut telemetry_status_seconds: u64 = 3;
    let mut telemetry_interval_seconds: u64 = 5;
    let mut telemetry_info_interval_seconds: u64 = 600;
    let mut health_enabled = true;
    let mut health_check_interval_seconds: u64 = 30;
    let mut packet_stall_seconds: u64 = 15;
    let mut restart_on_stall = false;
    let mut verbose = false;

    let mut args = args.into_iter().map(Into::into);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--input-file" => {
                let v = args.next().ok_or("missing value for --input-file")?;
                input_file = Some(PathBuf::from(v));
            }
            "--url" => {
                let v = args.next().ok_or("missing value for --url")?;
                url = Some(v);
            }
            "--user" => {
                user = Some(args.next().ok_or("missing value for --user")?);
            }
            "--password" => {
                password = Some(args.next().ok_or("missing value for --password")?);
            }
            "--out-dir" => {
                out_dir = Some(PathBuf::from(
                    args.next().ok_or("missing value for --out-dir")?,
                ));
            }
            "--pipe-dir" => {
                pipe_dir = Some(PathBuf::from(
                    args.next().ok_or("missing value for --pipe-dir")?,
                ));
            }
            "--no-recordings" => {
                no_recordings = true;
            }
            "--prefix" => {
                prefix = args.next().ok_or("missing value for --prefix")?;
            }
            "--max-channels" => {
                let v = args.next().ok_or("missing value for --max-channels")?;
                max_channels = v
                    .parse::<u8>()
                    .map_err(|_| "invalid --max-channels (expected 1..255)")?;
            }
            "--duration" => {
                let v = args.next().ok_or("missing value for --duration")?;
                duration_secs = v
                    .parse::<u64>()
                    .map_err(|_| "invalid --duration (expected integer seconds)")?;
            }
            "--chunk-size" => {
                let v = args.next().ok_or("missing value for --chunk-size")?;
                chunk_size = v.parse::<usize>().map_err(|_| "invalid --chunk-size")?;
            }
            "--telemetry-dir" => {
                telemetry_dir = Some(PathBuf::from(
                    args.next().ok_or("missing value for --telemetry-dir")?,
                ));
            }
            "--telemetry-status-seconds" => {
                let v = args
                    .next()
                    .ok_or("missing value for --telemetry-status-seconds")?;
                telemetry_status_seconds = v
                    .parse::<u64>()
                    .map_err(|_| "invalid --telemetry-status-seconds")?;
            }
            "--telemetry-interval-seconds" => {
                let v = args
                    .next()
                    .ok_or("missing value for --telemetry-interval-seconds")?;
                telemetry_interval_seconds = v
                    .parse::<u64>()
                    .map_err(|_| "invalid --telemetry-interval-seconds")?;
            }
            "--telemetry-info-interval-seconds" => {
                let v = args
                    .next()
                    .ok_or("missing value for --telemetry-info-interval-seconds")?;
                telemetry_info_interval_seconds = v
                    .parse::<u64>()
                    .map_err(|_| "invalid --telemetry-info-interval-seconds")?;
            }
            "--health-enabled" => {
                health_enabled = true;
            }
            "--health-disabled" => {
                health_enabled = false;
            }
            "--health-check-interval-seconds" => {
                let v = args
                    .next()
                    .ok_or("missing value for --health-check-interval-seconds")?;
                health_check_interval_seconds = v
                    .parse::<u64>()
                    .map_err(|_| "invalid --health-check-interval-seconds")?;
            }
            "--packet-stall-seconds" => {
                let v = args
                    .next()
                    .ok_or("missing value for --packet-stall-seconds")?;
                packet_stall_seconds = v
                    .parse::<u64>()
                    .map_err(|_| "invalid --packet-stall-seconds")?;
            }
            "--restart-on-stall" => {
                restart_on_stall = true;
            }
            "--verbose" => {
                verbose = true;
            }
            "-h" | "--help" => {
                return Ok(ParseOutcome::Help);
            }
            other => {
                return Err(format!("unknown argument: {other}"));
            }
        }
    }

    let out_dir = out_dir.ok_or("--out-dir is required")?;

    match (&input_file, &url) {
        (Some(_), Some(_)) => return Err("use only one of --input-file or --url".to_string()),
        (None, None) => return Err("one of --input-file or --url is required".to_string()),
        _ => {}
    }

    if max_channels == 0 {
        return Err("--max-channels must be at least 1".to_string());
    }
    if chunk_size == 0 {
        return Err("--chunk-size must be at least 1".to_string());
    }
    if telemetry_status_seconds == 0 {
        return Err("--telemetry-status-seconds must be at least 1".to_string());
    }
    if telemetry_interval_seconds == 0 {
        return Err("--telemetry-interval-seconds must be at least 1".to_string());
    }
    if telemetry_info_interval_seconds == 0 {
        return Err("--telemetry-info-interval-seconds must be at least 1".to_string());
    }
    if health_check_interval_seconds == 0 {
        return Err("--health-check-interval-seconds must be at least 1".to_string());
    }
    if packet_stall_seconds == 0 {
        return Err("--packet-stall-seconds must be at least 1".to_string());
    }

    Ok(ParseOutcome::Config(Box::new(Config {
        input_file,
        url,
        user,
        password,
        out_dir,
        pipe_dir,
        no_recordings,
        prefix,
        max_channels,
        duration_secs,
        chunk_size,
        telemetry_dir,
        telemetry_status_seconds,
        telemetry_interval_seconds,
        telemetry_info_interval_seconds,
        health_enabled,
        health_check_interval_seconds,
        packet_stall_seconds,
        restart_on_stall,
        verbose,
    })))
}

pub(crate) fn print_usage() {
    println!(
        "pdvr-demux-rs\n\n\
Usage:\n  pdvr-demux-rs --input-file <file> --out-dir <dir> [options]\n  pdvr-demux-rs --url <monitor_url> --out-dir <dir> [options]\n\n\
Options:\n  --input-file <path>\n  --url <http://host/monitor.cgi?...>\n  --user <username>\n  --password <password>\n  --out-dir <path>                     (required)\n  --pipe-dir <path>                    optional FIFO output directory\n  --no-recordings                      do not write ch*.h264 files to --out-dir\n  --prefix <name>                      default: ch\n  --max-channels <n>                   default: 16\n  --duration <seconds>                 default: 0 (until stopped)\n  --chunk-size <bytes>                 default: 65536\n  --telemetry-dir <path>               optional DVR diagnostics JSON output\n  --telemetry-status-seconds <n>       default: 3\n  --telemetry-interval-seconds <n>     default: 5\n  --telemetry-info-interval-seconds <n> default: 600\n  --health-enabled                     default\n  --health-disabled\n  --health-check-interval-seconds <n>  default: 30\n  --packet-stall-seconds <n>           default: 15\n  --restart-on-stall                   restart monitor.cgi after curl stalls\n  --verbose\n  -h, --help"
    );
}
