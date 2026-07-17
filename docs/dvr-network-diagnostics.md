# DVR Network Diagnostics

This note documents the non-video HTTP diagnostic traffic visible in a private DVR packet capture between a CMS client and the DVR.

Scope for this pass is limited to the plain-text `status.cgi` and `info.cgi` endpoints captured on July 17, 2026. No parser or CLI changes are included here, and no attempt is made to decode the binary `monitor.cgi` payload.

## Reproduce The Evidence

List the HTTP request flow for the two diagnostic endpoints:

```bash
tshark -r dvr.pcapng \
  -Y 'ip.addr==<client-ip> && ip.addr==<dvr-ip> && http.request && (http.request.uri contains "status.cgi" || http.request.uri contains "info.cgi")' \
  -T fields \
  -e frame.number -e frame.time -e tcp.stream -e http.request.method -e http.request.uri
```

Inspect the two `status.cgi` TCP streams observed in this capture:

```bash
tshark -r dvr.pcapng -qz follow,tcp,ascii,1
tshark -r dvr.pcapng -qz follow,tcp,ascii,13
```

Inspect the `info.cgi` response bodies:

```bash
tshark -r dvr.pcapng \
  -Y 'ip.addr==<client-ip> && ip.addr==<dvr-ip> && http.response && http.request.uri contains "info.cgi"' \
  -T fields \
  -e frame.number -e tcp.stream -e text
```

## Observed Request Flow

The HTTP diagnostic sequence repeats twice in the July 17, 2026 capture:

1. The client requests `GET /status.cgi` with a Basic auth header.
2. The DVR replies `401 Unauthorized` with a `WWW-Authenticate: Digest ...` challenge.
3. The client retries `GET /status.cgi` with Digest auth and receives `200 OK`.
4. About 166 ms later, the client performs a one-shot `GET /info.cgi` with Digest auth and receives `200 OK`.
5. The client then moves on to `monitor.cgi`, which is out of scope for this note.

Observed request timestamps:

- First cycle: `status.cgi` at `2026-07-17T01:13:18-0400`, `info.cgi` at `2026-07-17T01:13:19-0400`
- Second cycle: `status.cgi` at `2026-07-17T01:13:42-0400`, `info.cgi` at `2026-07-17T01:13:43-0400`

The note intentionally does not reproduce captured session identifiers or authentication material.

## `status.cgi`

### Transport Behavior

In both observed sessions, the authenticated `status.cgi` reply is `Content-Type: text/plain` with `Transfer-Encoding: chunked`.

This is not a single snapshot response. The server keeps streaming text chunks on the same HTTP response:

- The first chunk is a full status dump.
- Later chunks are mostly short updates carrying `CurrentTime`, `OperationTime`, and the power-rail fields.
- In the second stream, `PossibleRecordTime` also changes mid-stream from `35:06:00` to `35:05:00`.

In this capture, the first authenticated stream reports device time from `00:58:48` through `00:59:11`, then a fresh `status.cgi` session is opened and runs from `00:59:13` through `00:59:30`. That makes `status.cgi` look like a short-lived streaming poll rather than a one-request-per-second poll.

### Observed Fields

The following fields appear verbatim in the streamed `status.cgi` body:

| Field | Observed value(s) | Evidence-based meaning |
| --- | --- | --- |
| `CurrentTime` | `2026/07/17 00:58:48` through `2026/07/17 00:59:30` | DVR wall-clock time. It increments once per streamed update. |
| `OperationTime` | `13:48:17` through `13:48:59` | Likely uptime or time-since-boot. This is inferred from the label and monotonic increase. |
| `VideoConnectedChannel` | `FF2F` | Hex mask-like channel state for connected video inputs. Exact bit mapping is not derived here. |
| `AudioConnectedChannel` | `FFFF` | Hex mask-like channel state for connected audio-capable inputs. Exact bit mapping is not derived here. |
| `VideoRecordChannel` | `002F` | Hex mask-like state for channels actively recording video. Exact bit mapping is not derived here. |
| `AudioRecordChannel` | `0000` | No audio recording was active in the observed snapshots. |
| `AlarmChannel` | `0000` | No active alarm channel was observed. This is inferred from the field name. |
| `MotionChannel` | `0000` | No active motion-triggered channel was observed. This is inferred from the field name. |
| `MotionDetection` | `0020` | Nonzero while `MotionChannel` stays zero, which suggests a configured or armed state rather than an active motion event. Exact semantics remain unresolved. |
| `DigitalInput` | `0000` | No asserted digital inputs were observed. |
| `DigitalOutput` | `0000` | No asserted digital outputs were observed. |
| `TotalHddSize` | `997G` | Total internal recording storage. |
| `FreeHddSize` | `62G` | Free internal recording storage. |
| `PossibleRecordTime` | `35:06:00`, later `35:05:00` | Remaining record-time estimate. The countdown behavior is visible in-stream. |
| `BackupOn` | `No` | No backup job was running. |
| `BackupDevice` | `None` | No backup device was selected or attached. |
| `TotalBackupHddSize` | `0G` | No backup disk capacity was available. |
| `FreeBackupHddSize` | `0G` | No backup disk free space was available. |
| `RecordOn` | `Yes` | Recording was enabled at capture time. |
| `ScheduleOn` | `No` | The scheduler was not active at capture time. |
| `HardDiskOK` | `Ok` | Disk health summary reported by the DVR. |
| `12V` | `Ok: 0.00` | Power-rail health field. The status string is populated, but the numeric value is always `0.00` in this capture. |
| `5V` | `Ok: 0.00` | Same behavior as `12V`. |
| `3.3V` | `Ok: 0.00` | Same behavior as `12V`. |
| `2.5V` | `Ok: 0.00` | Same behavior as `12V`. |
| `CoreVoltage` | `Ok: 0.00` | Same behavior as `12V`. |

## `info.cgi`

### Transport Behavior

`info.cgi` is a conventional one-shot HTTP response rather than a live stream. Both observed responses are identical `200 OK` chunked text bodies of 986 octets.

### Observed Inventory Fields

The response body is XML-like tagged text:

```text
<System>
  ...
</System>
```

Observed fields below preserve protocol shape while redacting device-specific inventory values.

| Field | Observed value(s) | Meaning |
| --- | --- | --- |
| `ProtocolVersion` | `PDVR/1.0` | DVR control-protocol version string. |
| `Model` | `H.264 Simple 8Ch Plus` | Product/model family reported by firmware. |
| `HostName` | `<device-hostname>` | Device hostname. Redacted because this can identify a private DVR. |
| `CPUVersion` | `CPU/XM31X-APP-C072715.1212` | CPU-side firmware/component version. |
| `ApplicationVersion` | `APPLICATION/XM31X-APP-C072715.1212` | Main application firmware version. |
| `MicomVersion` | `MICOM/XM31X-MCU-0.0.0.0` | Microcontroller component version. |
| `FPGAVersion` | `FPGA/NONE` | FPGA component version, here explicitly absent. |
| `BIOSVersion` | `BIOS/XM31X-BFW-0.0.0.29` | BIOS/boot firmware version. |
| `KernelVersion` | `KERNEL/XM31X-LNX-0.0.0.0` | Kernel component version. |
| `EncoderVersion` | `ENCODER/` | Encoder version field is present but empty after the slash. |
| `CameraCount` | `8` | Camera input count. |
| `AudioCount` | `1` | Audio input count. |
| `AlarmInCount` | `8` | Alarm input count. |
| `AlarmOutCount` | `1` | Alarm output count. |
| `RecordFPS` | `240` | Aggregate record frame-rate budget reported by the DVR. |
| `Video` | `NTSC` | Video standard. |
| `AllowModes` | `DisplayMModel`, `CameraMModel`, `NormalRecordMModel`, `EventRecordMModel`, `DeviceRecordMModel`, `ScheduleMode1MModel`, `ScheduleMode2MModel`, `ScheduleMode3MModel`, `ScheduleMode4MModel`, `SystemMModel`, `Schedule`, `Network`, `POSMModel` | Mode/capability list exposed to the client UI. Exact UX mapping is inferred from the names. |
| `Remark` | `None` | Free-form remark field, empty in practice. |
| `Auth` | `Super` | Effective account role returned for this session. |
| `CustomMode` | `14` | Numeric mode/capability code. Exact semantics are not derived here. |
| `Privilege` | `Menu`, `Backup`, `Playback`, `Ptz`, `RecStop`, `ScheStop`, `System`, `Disk`, `Account`, `Time` | Explicit privilege set returned to the client. |

## Out Of Scope

This note intentionally does not analyze:

- The `monitor.cgi` HTTP request parameters beyond noting that it follows the diagnostic calls
- The binary preamble returned by `monitor.cgi`
- The `H26C` media payload carried after the `monitor.cgi` setup

Those belong in a separate stream-format note or parser-oriented pass.
