# DVR protocol and transport notes

The demuxer consumes the byte response from `monitor.cgi` and searches for the
ASCII `H26C` frame marker. Each frame starts with a 56-byte header. The length
at bytes 4 through 7 is a little-endian value that includes the header, and the
zero-based channel index is stored at byte 16. The payload after the header is
Annex B H.264; the demuxer trims bytes before the first three- or four-byte
start code.

The stream may split a frame across arbitrary reads and may contain unrelated
bytes before a valid marker. A reconnect always starts a fresh parser buffer so
an incomplete header cannot join the next HTTP response. Live reads use curl's
`--fail`, connection timeout, speed timeout, bounded channel, and hard
`--max-time` duration. HTTP 401/5xx failures (curl exit 22) and invalid URL
arguments (exit 3) fail immediately. Other restart-mode failures use at most
five consecutive retries with exponential backoff; a valid packet resets that
consecutive-failure budget.

`status.cgi` and `info.cgi` use the same HTTP digest credentials. A status
sample is accepted only when it contains both `HardDiskOK` and `RecordOn`.
Status curl timeouts are accepted only when those complete fields were
received; empty or truncated samples do not update freshness timestamps.
`info.cgi` timeouts and HTTP failures are errors.

Packet captures and DVR addresses are intentionally excluded from this
document and from the repository.
