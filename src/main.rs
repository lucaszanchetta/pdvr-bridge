mod telemetry;

use std::collections::{BTreeMap, HashMap};
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// This binary handles one narrow job:
// - read a PDVR byte stream from a saved file or live `monitor.cgi` response
// - resynchronize on `H26C` packet boundaries even when chunks split packets
// - extract the embedded H.264 Annex B payload from each packet
// - write per-channel `.h264` files and optionally mirror the same bytes to FIFOs
//
// The implementation is intentionally lightweight: a single in-memory packet buffer,
// on-demand file handles per channel, and `curl` for live HTTP transport.

const MAGIC: &[u8; 4] = b"H26C";
const HEADER_SIZE: usize = 56;
const MIN_PACKET: usize = HEADER_SIZE;
const MAX_PACKET: usize = 2 * 1024 * 1024;
const DEFAULT_CHUNK: usize = 64 * 1024;
const STATS_PUBLISH_INTERVAL: Duration = Duration::from_secs(1);
const PIPE_RETRY_INTERVAL: Duration = Duration::from_millis(250);

#[derive(Default)]
/// Runtime counters printed at the end of a run.
struct Stats {
    packets_total: u64,
    packets_written: u64,
    bytes_in: u64,
    bytes_video: u64,
}

/// Parsed command-line configuration.
///
/// The tool has two mutually exclusive inputs:
/// - `input_file` for offline replay from a captured PDVR stream
/// - `url` for live reads from `monitor.cgi`
struct Config {
    input_file: Option<PathBuf>,
    url: Option<String>,
    user: Option<String>,
    password: Option<String>,
    out_dir: PathBuf,
    pipe_dir: Option<PathBuf>,
    no_recordings: bool,
    prefix: String,
    max_channels: u8,
    duration_secs: u64,
    chunk_size: usize,
    telemetry_dir: Option<PathBuf>,
    telemetry_status_seconds: u64,
    telemetry_interval_seconds: u64,
    telemetry_info_interval_seconds: u64,
    health_enabled: bool,
    health_check_interval_seconds: u64,
    packet_stall_seconds: u64,
    restart_on_stall: bool,
    verbose: bool,
}

enum ParseOutcome {
    Config(Box<Config>),
    Help,
}

/// Incremental H26C packet parser plus output fan-out.
///
/// `feed()` accepts arbitrary byte chunks. It keeps enough trailing bytes to recover from
/// chunk boundaries and line noise, then hands complete packets to `handle_packet()`.
struct Demuxer {
    out_dir: PathBuf,
    pipe_dir: Option<PathBuf>,
    no_recordings: bool,
    prefix: String,
    max_channels: u8,
    verbose: bool,
    buf: Vec<u8>,
    writers: HashMap<u8, BufWriter<File>>,
    pipe_writers: HashMap<u8, File>,
    pipe_retry_after: HashMap<u8, Instant>,
    channel_stats: BTreeMap<u8, telemetry::ChannelDemuxStats>,
    shared_stats: Option<telemetry::SharedDemuxStats>,
    last_stats_publish_at: Option<Instant>,
    stats: Stats,
}

impl Demuxer {
    fn new(
        out_dir: PathBuf,
        pipe_dir: Option<PathBuf>,
        no_recordings: bool,
        prefix: String,
        max_channels: u8,
        verbose: bool,
        shared_stats: Option<telemetry::SharedDemuxStats>,
    ) -> Self {
        Self {
            out_dir,
            pipe_dir,
            no_recordings,
            prefix,
            max_channels,
            verbose,
            buf: Vec::with_capacity(256 * 1024),
            writers: HashMap::new(),
            pipe_writers: HashMap::new(),
            pipe_retry_after: HashMap::new(),
            channel_stats: BTreeMap::new(),
            shared_stats,
            last_stats_publish_at: None,
            stats: Stats::default(),
        }
    }

    fn publish_stats(&self) {
        let Some(shared_stats) = &self.shared_stats else {
            return;
        };
        if let Ok(mut snapshot) = shared_stats.lock() {
            *snapshot = telemetry::DemuxStatsSnapshot {
                packets_total: self.stats.packets_total,
                packets_written: self.stats.packets_written,
                bytes_in: self.stats.bytes_in,
                bytes_video: self.stats.bytes_video,
                channels: self.channel_stats.clone(),
            };
        }
    }

    fn publish_stats_if_due(&mut self) {
        if self.shared_stats.is_none() {
            return;
        }

        let now = Instant::now();
        if self
            .last_stats_publish_at
            .map(|last| now.duration_since(last) < STATS_PUBLISH_INTERVAL)
            .unwrap_or(false)
        {
            return;
        }

        self.publish_stats();
        self.last_stats_publish_at = Some(now);
    }

    fn publish_stats_force(&mut self) {
        if self.shared_stats.is_none() {
            return;
        }
        self.publish_stats();
        self.last_stats_publish_at = Some(Instant::now());
    }

    fn writer_for_channel(&mut self, channel_num: u8) -> io::Result<&mut BufWriter<File>> {
        if !self.writers.contains_key(&channel_num) {
            let path = self
                .out_dir
                .join(format!("{}{}.h264", self.prefix, channel_num));
            if self.verbose {
                println!("[open] {}", path.display());
            }
            let file = OpenOptions::new().create(true).append(true).open(path)?;
            self.writers.insert(channel_num, BufWriter::new(file));
        }
        Ok(self.writers.get_mut(&channel_num).expect("writer exists"))
    }

    /// Best-effort FIFO open for a channel.
    ///
    /// The FIFO side is intentionally lazy so the demuxer can continue writing recordings
    /// even when no live consumer is currently attached.
    fn maybe_open_pipe_writer(&mut self, channel_num: u8) -> io::Result<()> {
        if self.pipe_dir.is_none() || self.pipe_writers.contains_key(&channel_num) {
            return Ok(());
        }

        if self
            .pipe_retry_after
            .get(&channel_num)
            .is_some_and(|retry_at| Instant::now() < *retry_at)
        {
            return Ok(());
        }

        let pipe_path = self
            .pipe_dir
            .as_ref()
            .expect("pipe_dir checked")
            .join(format!("{}{}.h264", self.prefix, channel_num));

        // O_NONBLOCK avoids deadlock when no FIFO reader is attached.
        let opened = OpenOptions::new()
            .write(true)
            .custom_flags(0x800) // O_NONBLOCK
            .open(&pipe_path);

        match opened {
            Ok(file) => {
                if self.verbose {
                    println!("[pipe-open] {}", pipe_path.display());
                }
                self.pipe_writers.insert(channel_num, file);
                self.pipe_retry_after.remove(&channel_num);
                Ok(())
            }
            Err(e) => {
                // ENXIO means no reader yet; defer until next packet.
                self.pipe_retry_after
                    .insert(channel_num, Instant::now() + PIPE_RETRY_INTERVAL);
                if self.verbose && e.raw_os_error() != Some(6) {
                    eprintln!("[pipe-open-error] {}: {}", pipe_path.display(), e);
                }
                Ok(())
            }
        }
    }

    /// Write a channel payload to the matching FIFO when pipe output is enabled.
    ///
    /// Any write failure drops the cached handle so the next packet will attempt a reopen.
    fn write_pipe_channel(&mut self, channel_num: u8, payload: &[u8]) {
        if self.pipe_dir.is_none() {
            return;
        }

        if self.maybe_open_pipe_writer(channel_num).is_err() {
            return;
        }

        if let Some(writer) = self.pipe_writers.get_mut(&channel_num) {
            if let Err(e) = writer.write_all(payload) {
                if self.verbose {
                    eprintln!("[pipe-write-error] ch{}: {}", channel_num, e);
                }
                // Drop on error and reopen lazily on next packet.
                self.pipe_writers.remove(&channel_num);
                self.pipe_retry_after
                    .insert(channel_num, Instant::now() + PIPE_RETRY_INTERVAL);
            }
        }
    }

    fn feed(&mut self, chunk: &[u8]) -> io::Result<()> {
        if chunk.is_empty() {
            return Ok(());
        }

        self.stats.bytes_in += chunk.len() as u64;
        let mut buf = std::mem::take(&mut self.buf);
        buf.extend_from_slice(chunk);
        let result = self.parse_buffer(&mut buf);
        self.buf = buf;
        self.publish_stats_if_due();
        result
    }

    fn parse_buffer(&mut self, buf: &mut Vec<u8>) -> io::Result<()> {
        let mut cursor = 0;

        loop {
            if buf.len().saturating_sub(cursor) < 8 {
                break;
            }

            if &buf[cursor..cursor + 4] != MAGIC {
                if let Some(idx) = find_magic(&buf[cursor..]) {
                    // Advance to the next candidate header without shifting the buffer.
                    cursor += idx;
                    if buf.len() - cursor < 8 {
                        break;
                    }
                } else {
                    // Keep only the last 3 bytes so a future chunk can still complete "H26C".
                    cursor = buf.len().saturating_sub(3);
                    break;
                }
            }

            let pkt_len =
                u32::from_le_bytes(buf[cursor + 4..cursor + 8].try_into().expect("len bytes"))
                    as usize;
            if !(MIN_PACKET..=MAX_PACKET).contains(&pkt_len) {
                // Bad sync: advance one byte and continue scanning.
                cursor += 1;
                continue;
            }

            if buf.len() - cursor < pkt_len {
                break;
            }

            let end = cursor + pkt_len;
            self.handle_packet(&buf[cursor..end])?;
            cursor = end;
        }

        if cursor > 0 {
            buf.copy_within(cursor.., 0);
            buf.truncate(buf.len() - cursor);
        }
        Ok(())
    }

    /// Extract the packet payload and map the stream's zero-based channel index into the
    /// one-based channel numbering used in output filenames (`ch1.h264`, `ch2.h264`, ...).
    fn handle_packet(&mut self, pkt: &[u8]) -> io::Result<()> {
        self.stats.packets_total += 1;
        if pkt.len() < HEADER_SIZE {
            return Ok(());
        }

        let channel_num = pkt[16].saturating_add(1);
        if channel_num == 0 || channel_num > self.max_channels {
            return Ok(());
        }

        let mut payload = &pkt[HEADER_SIZE..];
        if payload.is_empty() {
            return Ok(());
        }

        // Some packets include preamble bytes before the Annex B start code. Trim them so the
        // output files remain valid standalone H.264 elementary streams.
        match find_start_code(payload) {
            Some(0) => {}
            Some(idx) => payload = &payload[idx..],
            None => return Ok(()),
        }

        if !self.no_recordings {
            let writer = self.writer_for_channel(channel_num)?;
            writer.write_all(payload)?;
        }
        self.write_pipe_channel(channel_num, payload);
        self.stats.packets_written += 1;
        self.stats.bytes_video += payload.len() as u64;
        let channel_stats = self.channel_stats.entry(channel_num).or_default();
        channel_stats.packets_written += 1;
        channel_stats.bytes_video += payload.len() as u64;
        channel_stats.last_packet_at = Some(telemetry::now_unix_secs());
        Ok(())
    }

    fn flush_all(&mut self) -> io::Result<()> {
        for writer in self.writers.values_mut() {
            writer.flush()?;
        }
        for writer in self.pipe_writers.values_mut() {
            writer.flush()?;
        }
        self.publish_stats_force();
        Ok(())
    }
}

/// Scan for the next H26C magic marker in a noisy or misaligned byte stream.
fn find_magic(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == MAGIC)
}

/// Find the first Annex B start code inside a packet payload.
///
/// The DVR has been observed to emit both 3-byte and 4-byte prefixes.
fn find_start_code(data: &[u8]) -> Option<usize> {
    if data.len() < 3 {
        return None;
    }

    for i in 0..(data.len() - 2) {
        if i + 4 <= data.len() && data[i..i + 4] == [0, 0, 0, 1] {
            return Some(i);
        }
        if data[i..i + 3] == [0, 0, 1] {
            return Some(i);
        }
    }
    None
}

fn parse_args() -> Result<ParseOutcome, String> {
    parse_args_from(env::args().skip(1))
}

/// Parse CLI arguments without pulling in an argument-parsing crate.
///
/// This keeps the binary dependency-free and also makes the parser easy to test directly.
fn parse_args_from<I, S>(args: I) -> Result<ParseOutcome, String>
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

fn print_usage() {
    println!(
        "pdvr-demux-rs\n\n\
Usage:\n  pdvr-demux-rs --input-file <file> --out-dir <dir> [options]\n  pdvr-demux-rs --url <monitor_url> --out-dir <dir> [options]\n\n\
Options:\n  --input-file <path>\n  --url <http://host/monitor.cgi?...>\n  --user <username>\n  --password <password>\n  --out-dir <path>                     (required)\n  --pipe-dir <path>                    optional FIFO output directory\n  --no-recordings                      do not write ch*.h264 files to --out-dir\n  --prefix <name>                      default: ch\n  --max-channels <n>                   default: 16\n  --duration <seconds>                 default: 0 (until stopped)\n  --chunk-size <bytes>                 default: 65536\n  --telemetry-dir <path>               optional DVR diagnostics JSON output\n  --telemetry-status-seconds <n>       default: 3\n  --telemetry-interval-seconds <n>     default: 5\n  --telemetry-info-interval-seconds <n> default: 600\n  --health-enabled                     default\n  --health-disabled\n  --health-check-interval-seconds <n>  default: 30\n  --packet-stall-seconds <n>           default: 15\n  --restart-on-stall                   restart monitor.cgi after curl stalls\n  --verbose\n  -h, --help"
    );
}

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

/// Spawn curl as the live transport for `monitor.cgi`.
///
/// The demuxer only cares about the raw response body; curl handles HTTP auth and streaming.
fn spawn_curl(
    url: &str,
    user: Option<&str>,
    password: Option<&str>,
    stall_seconds: Option<u64>,
) -> io::Result<Child> {
    let mut cmd = Command::new("curl");
    cmd.arg("-sS");

    if let (Some(u), Some(p)) = (user, password) {
        cmd.arg("--digest");
        cmd.arg("-u");
        cmd.arg(format!("{u}:{p}"));
    }

    if let Some(seconds) = stall_seconds {
        cmd.arg("--speed-limit").arg("1");
        cmd.arg("--speed-time").arg(seconds.to_string());
    }

    cmd.arg(url);
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::inherit());
    cmd.spawn()
}

/// Read a live `monitor.cgi` stream until EOF or the optional duration limit, feeding bytes
/// into the same incremental parser used for file replay.
fn run_url_mode(cfg: &Config, demuxer: &mut Demuxer) -> Result<(), String> {
    let url = cfg.url.as_ref().expect("url set");
    let start = Instant::now();
    let duration = if cfg.duration_secs == 0 {
        None
    } else {
        Some(Duration::from_secs(cfg.duration_secs))
    };
    let stall_seconds = cfg.restart_on_stall.then_some(cfg.packet_stall_seconds);

    loop {
        if duration
            .map(|limit| start.elapsed() >= limit)
            .unwrap_or(false)
        {
            return Ok(());
        }

        let mut child = spawn_curl(
            url,
            cfg.user.as_deref(),
            cfg.password.as_deref(),
            stall_seconds,
        )
        .map_err(|e| format!("failed to start curl: {e}"))?;

        let stdout: ChildStdout = child.stdout.take().ok_or("failed to capture curl stdout")?;

        let mut reader = BufReader::new(stdout);
        let mut chunk = vec![0_u8; cfg.chunk_size];

        loop {
            if let Some(limit) = duration {
                // This is a cooperative time check around blocking reads, not a strict read timeout.
                if start.elapsed() >= limit {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Ok(());
                }
            }

            let n = reader
                .read(&mut chunk)
                .map_err(|e| format!("read error from curl stream: {e}"))?;
            if n == 0 {
                break;
            }
            demuxer
                .feed(&chunk[..n])
                .map_err(|e| format!("demux feed error: {e}"))?;
        }

        let status = child
            .wait()
            .map_err(|e| format!("failed to wait for curl: {e}"))?;
        if !cfg.restart_on_stall {
            return Ok(());
        }
        if cfg.verbose {
            eprintln!("[monitor-restart] curl exited with {status}; restarting");
        }
        std::thread::sleep(Duration::from_secs(1));
    }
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
        run_url_mode(&cfg, &mut demuxer)
    };

    if let Err(e) = demuxer.flush_all() {
        eprintln!("flush error: {e}");
    }

    if let Some(worker) = telemetry_worker {
        worker.stop();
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
mod tests {
    use super::*;
    use std::io::Read;
    use std::path::Path;
    use std::time::{SystemTime, UNIX_EPOCH};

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
}
