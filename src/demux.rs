//! H26C framing, parser state, and output fan-out.
//!
//! This module owns packet parsing and delivery counters so the binary entry point
//! only coordinates CLI, telemetry, and transport lifecycle.

use std::collections::{hash_map::Entry, BTreeMap, HashMap, VecDeque};
use std::fs::{File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::telemetry;

/// The H26C marker used by PDVR monitor.cgi streams.
pub(crate) const MAGIC: &[u8; 4] = b"H26C";
pub(crate) const HEADER_SIZE: usize = 56;
pub(crate) const DEFAULT_CHUNK: usize = 64 * 1024;

/// Locate the next packet marker in arbitrary transport bytes.
pub(crate) fn find_magic(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|window| window == MAGIC)
}

/// Locate a three- or four-byte Annex B start code.
pub(crate) fn find_start_code(data: &[u8]) -> Option<usize> {
    if data.len() < 3 {
        return None;
    }
    for index in 0..(data.len() - 2) {
        if index + 4 <= data.len() && data[index..index + 4] == [0, 0, 0, 1] {
            return Some(index);
        }
        if data[index..index + 3] == [0, 0, 1] {
            return Some(index);
        }
    }
    None
}

const MIN_PACKET: usize = HEADER_SIZE;
const MAX_PACKET: usize = 2 * 1024 * 1024;
const STATS_PUBLISH_INTERVAL: Duration = Duration::from_secs(1);
const PIPE_RETRY_INTERVAL: Duration = Duration::from_millis(250);
const MAX_PENDING_FIFO_PACKETS: usize = 32;
const MAX_PENDING_FIFO_BYTES: usize = 2 * 1024 * 1024;

#[derive(Default)]
/// Runtime counters printed at the end of a run.
pub(crate) struct Stats {
    pub(crate) packets_total: u64,
    pub(crate) packets_valid: u64,
    pub(crate) packets_written: u64,
    pub(crate) bytes_in: u64,
    pub(crate) bytes_video: u64,
    pub(crate) packets_parsed: u64,
    pub(crate) packets_recorded: u64,
    pub(crate) packets_fifo_delivered: u64,
    pub(crate) packets_fifo_dropped: u64,
    pub(crate) last_parsed_at: Option<u64>,
    pub(crate) last_recorded_at: Option<u64>,
    pub(crate) last_fifo_delivered_at: Option<u64>,
}

struct PendingPacket {
    bytes: Vec<u8>,
    offset: usize,
}

/// Incremental H26C packet parser plus output fan-out.
///
/// `feed()` accepts arbitrary byte chunks. It keeps enough trailing bytes to recover from
/// chunk boundaries and line noise, then hands complete packets to `handle_packet()`.
pub(crate) struct Demuxer {
    out_dir: PathBuf,
    pipe_dir: Option<PathBuf>,
    no_recordings: bool,
    prefix: String,
    max_channels: u8,
    verbose: bool,
    buf: Vec<u8>,
    writers: HashMap<u8, BufWriter<File>>,
    pub(crate) pipe_writers: HashMap<u8, File>,
    pipe_pending: HashMap<u8, VecDeque<PendingPacket>>,
    pipe_pending_bytes: HashMap<u8, usize>,
    pub(crate) pipe_retry_after: HashMap<u8, Instant>,
    channel_stats: BTreeMap<u8, telemetry::ChannelDemuxStats>,
    shared_stats: Option<telemetry::SharedDemuxStats>,
    pub(crate) last_stats_publish_at: Option<Instant>,
    pub(crate) stats: Stats,
}

impl Demuxer {
    pub(crate) fn new(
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
            pipe_pending: HashMap::new(),
            pipe_pending_bytes: HashMap::new(),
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
                packets_valid: self.stats.packets_valid,
                packets_written: self.stats.packets_written,
                bytes_in: self.stats.bytes_in,
                bytes_video: self.stats.bytes_video,
                channels: self.channel_stats.clone(),
                packets_parsed: self.stats.packets_parsed,
                packets_recorded: self.stats.packets_recorded,
                packets_fifo_delivered: self.stats.packets_fifo_delivered,
                packets_fifo_dropped: self.stats.packets_fifo_dropped,
                last_parsed_at: self.stats.last_parsed_at,
                last_recorded_at: self.stats.last_recorded_at,
                last_fifo_delivered_at: self.stats.last_fifo_delivered_at,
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

    pub(crate) fn reset_incomplete(&mut self) {
        // A reconnect starts a fresh monitor.cgi byte stream. Do not let an incomplete
        // packet header from the previous response join the next response.
        self.buf.clear();
    }

    fn writer_for_channel(&mut self, channel_num: u8) -> io::Result<&mut BufWriter<File>> {
        match self.writers.entry(channel_num) {
            Entry::Occupied(entry) => Ok(entry.into_mut()),
            Entry::Vacant(entry) => {
                let path = self
                    .out_dir
                    .join(format!("{}{}.h264", self.prefix, channel_num));
                if self.verbose {
                    println!("[open] {}", path.display());
                }
                let file = OpenOptions::new().create(true).append(true).open(path)?;
                Ok(entry.insert(BufWriter::new(file)))
            }
        }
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
            .custom_flags(libc::O_NONBLOCK)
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
                if self.verbose && e.raw_os_error() != Some(libc::ENXIO) {
                    eprintln!("[pipe-open-error] {}: {}", pipe_path.display(), e);
                }
                Ok(())
            }
        }
    }

    fn clear_pipe_queue(&mut self, channel_num: u8) -> u64 {
        let dropped = self
            .pipe_pending
            .remove(&channel_num)
            .map(|queue| queue.len() as u64)
            .unwrap_or(0);
        self.pipe_pending_bytes.remove(&channel_num);
        self.pipe_writers.remove(&channel_num);
        self.pipe_retry_after
            .insert(channel_num, Instant::now() + PIPE_RETRY_INTERVAL);
        dropped
    }

    /// Drain a bounded queue without blocking the demux parser. A write error removes the
    /// handle and accounts for every queued packet, including packets older than this call.
    fn drain_pipe(&mut self, channel_num: u8) -> (u64, u64) {
        let mut delivered = 0_u64;
        loop {
            let result = {
                let Some(queue) = self.pipe_pending.get(&channel_num) else {
                    break;
                };
                let Some(front) = queue.front() else {
                    break;
                };
                let Some(writer) = self.pipe_writers.get_mut(&channel_num) else {
                    break;
                };
                writer.write(&front.bytes[front.offset..])
            };
            match result {
                Ok(0) => break,
                Err(ref e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Ok(n) => {
                    let queue = self
                        .pipe_pending
                        .get_mut(&channel_num)
                        .expect("queue exists");
                    let front = queue.front_mut().expect("queue nonempty");
                    front.offset += n;
                    if let Some(bytes) = self.pipe_pending_bytes.get_mut(&channel_num) {
                        *bytes = bytes.saturating_sub(n);
                    }
                    if front.offset == front.bytes.len() {
                        queue.pop_front();
                        delivered += 1;
                    }
                }
                Err(e) => {
                    if self.verbose {
                        eprintln!("[pipe-write-error] ch{}: {}", channel_num, e);
                    }
                    let dropped = self.clear_pipe_queue(channel_num);
                    return (delivered, dropped);
                }
            }
        }
        (delivered, 0)
    }

    fn discard_pipe_queue(&mut self, channel_num: u8) -> u64 {
        let dropped = self
            .pipe_pending
            .remove(&channel_num)
            .map(|queue| queue.len() as u64)
            .unwrap_or(0);
        self.pipe_pending_bytes.remove(&channel_num);
        if dropped > 0 {
            self.pipe_writers.remove(&channel_num);
        }
        dropped
    }

    fn account_fifo_result(&mut self, delivered: u64, dropped: u64) {
        self.stats.packets_fifo_delivered += delivered;
        self.stats.packets_fifo_dropped += dropped;
        if delivered > 0 {
            self.stats.last_fifo_delivered_at = Some(telemetry::now_unix_secs());
        }
    }

    fn queue_pipe_packet(&mut self, channel_num: u8, bytes: &[u8]) -> bool {
        let pending_bytes = self.pipe_pending_bytes.entry(channel_num).or_default();
        let queue = self.pipe_pending.entry(channel_num).or_default();
        if queue.len() >= MAX_PENDING_FIFO_PACKETS
            || pending_bytes.saturating_add(bytes.len()) > MAX_PENDING_FIFO_BYTES
        {
            return false;
        }
        queue.push_back(PendingPacket {
            bytes: bytes.to_vec(),
            offset: 0,
        });
        *pending_bytes += bytes.len();
        true
    }

    /// Write a channel payload to the matching FIFO when pipe output is enabled.
    /// Returns completed packets and packets dropped from the bounded queue.
    fn write_pipe_channel(&mut self, channel_num: u8, payload: &[u8]) -> (u64, u64) {
        if self.pipe_dir.is_none() {
            return (0, 0);
        }
        if self.maybe_open_pipe_writer(channel_num).is_err()
            || !self.pipe_writers.contains_key(&channel_num)
        {
            self.account_fifo_result(0, 1);
            return (0, 1);
        }

        let (mut delivered, mut dropped) = self.drain_pipe(channel_num);
        if !self.pipe_writers.contains_key(&channel_num) {
            dropped += 1;
            self.account_fifo_result(delivered, dropped);
            return (delivered, dropped);
        }
        let queue_is_empty = self
            .pipe_pending
            .get(&channel_num)
            .map(VecDeque::is_empty)
            .unwrap_or(true);
        if queue_is_empty {
            let write_result = loop {
                let result = self
                    .pipe_writers
                    .get_mut(&channel_num)
                    .expect("pipe writer exists")
                    .write(payload);
                if !matches!(&result, Err(error) if error.kind() == io::ErrorKind::Interrupted) {
                    break result;
                }
            };
            match write_result {
                Ok(n) if n == payload.len() => delivered += 1,
                Ok(n) => {
                    let remainder = &payload[n..];
                    if !self.queue_pipe_packet(channel_num, remainder) {
                        dropped += 1;
                    } else {
                        let (new_delivered, new_dropped) = self.drain_pipe(channel_num);
                        delivered += new_delivered;
                        dropped += new_dropped;
                    }
                }
                Err(ref error) if error.kind() == io::ErrorKind::WouldBlock => {
                    if !self.queue_pipe_packet(channel_num, payload) {
                        dropped += 1;
                    }
                }
                Err(error) => {
                    if self.verbose {
                        eprintln!("[pipe-write-error] ch{}: {}", channel_num, error);
                    }
                    self.clear_pipe_queue(channel_num);
                    dropped += 1;
                }
            }
        } else if !self.queue_pipe_packet(channel_num, payload) {
            dropped += 1;
        } else {
            let (new_delivered, new_dropped) = self.drain_pipe(channel_num);
            delivered += new_delivered;
            dropped += new_dropped;
        }
        self.account_fifo_result(delivered, dropped);
        (delivered, dropped)
    }

    pub(crate) fn feed(&mut self, chunk: &[u8]) -> io::Result<()> {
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
        self.stats.packets_parsed += 1;
        self.stats.last_parsed_at = Some(telemetry::now_unix_secs());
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
        self.stats.packets_valid += 1;

        let mut recorded = false;
        if !self.no_recordings {
            let writer = self.writer_for_channel(channel_num)?;
            writer.write_all(payload)?;
            recorded = true;
            self.stats.packets_recorded += 1;
            self.stats.last_recorded_at = Some(telemetry::now_unix_secs());
        }
        let (fifo_delivered, fifo_dropped) = self.write_pipe_channel(channel_num, payload);
        self.stats.packets_written += if recorded { 1 } else { fifo_delivered };
        self.stats.bytes_video += payload.len() as u64;
        let channel_stats = self.channel_stats.entry(channel_num).or_default();
        channel_stats.packets_written += if recorded { 1 } else { fifo_delivered };
        channel_stats.bytes_video += payload.len() as u64;
        channel_stats.last_packet_at = Some(telemetry::now_unix_secs());
        if recorded {
            channel_stats.packets_recorded += 1;
            channel_stats.last_recorded_at = self.stats.last_recorded_at;
        }
        if fifo_delivered > 0 {
            channel_stats.packets_fifo_delivered += fifo_delivered;
            channel_stats.last_fifo_delivered_at = self.stats.last_fifo_delivered_at;
        }
        if fifo_dropped > 0 {
            channel_stats.packets_fifo_dropped += fifo_dropped;
        }
        Ok(())
    }

    pub(crate) fn flush_all(&mut self) -> io::Result<()> {
        let channels: Vec<u8> = self.pipe_pending.keys().copied().collect();
        for channel_num in channels {
            let (delivered, mut dropped) = self.drain_pipe(channel_num);
            dropped += self.discard_pipe_queue(channel_num);
            self.account_fifo_result(delivered, dropped);
            if self.no_recordings {
                self.stats.packets_written += delivered;
            }
            if let Some(channel_stats) = self.channel_stats.get_mut(&channel_num) {
                if self.no_recordings {
                    channel_stats.packets_written += delivered;
                }
                channel_stats.packets_fifo_delivered += delivered;
                channel_stats.packets_fifo_dropped += dropped;
                if delivered > 0 {
                    channel_stats.last_fifo_delivered_at = self.stats.last_fifo_delivered_at;
                }
            }
        }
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
