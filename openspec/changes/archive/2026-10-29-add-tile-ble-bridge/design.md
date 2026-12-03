# Design

## Context

See `proposal.md` for motivation. The relevant constraints:

- Termux runs as an unprivileged Android app and cannot access the Bluetooth adapter directly. Android only grants BLE access to an app holding the platform BLE permissions.
- The Rust arm must remain the only place Tile protocol logic lives; the APK must stay a generic BLE pipe so it can be reused for other BLE devices.
- The user explicitly wants a spike proving the compatibility layers before end-to-end code.
- octx is Rust-only: the arm is a Rust binary in the Cargo workspace. The APK is a separate artifact, not compiled by `cargo`.
- No hardcoded default ports.

The two unproven layers are:
1. **Transport:** can Termux drive an Android app's BLE stack over a local socket, reliably, on one device?
2. **Protocol:** does the reverse-engineered Tile protocol from `lesleyxyz/node-tile` work against the user's actual Tiles?

## Goals / Non-Goals

**Goals:**
- A `tile` arm with `list`, `ring`, `status`, `listen` commands.
- A minimal, headless Android APK exposing generic BLE operations over a local JSON protocol.
- A dynamic, discovered bridge endpoint — no default port.
- A spike that proves transport and protocol against real hardware before full implementation.

**Non-Goals:**
- No Tile account integration, no cloud sync, no official-app dependency.
- No APK UI beyond what is needed to start/stop the service and grant BLE permissions.
- No support for non-Tile BLE devices in the arm (the bridge itself remains generic, but the arm is Tile-only).
- No automatic APK installation from `octx x tile` in the first version; the skill documents the prerequisite.

## Decisions

### 1. Transport: localhost TCP with a Termux-chosen dynamic port
Termux picks a free ephemeral port and starts the APK's bridge service with that port via an Android intent (`am startservice -n <pkg>/.BridgeService --es port <n>`). The APK binds `127.0.0.1:<port>` and speaks newline-delimited JSON. Termux then connects to the same port.

*Alternatives considered:*
- **Fixed port** — rejected; user explicitly ruled out default ports.
- **Port file discovery** — an APK writing to shared storage and Termux reading it works on older Android but breaks under scoped storage on Android 11+. The intent approach avoids the filesystem entirely.
- **Unix domain socket** — Android app sandboxes and SELinux make cross-app UDS access fragile. TCP loopback is the simplest reliable path.
- **ADB broadcast per command** — too slow and noisy for streaming events; the socket keeps a persistent stream.

### 2. Bridge protocol: newline-delimited JSON, request/response plus event stream
Commands: `scan`, `connect`, `read`, `write`, `subscribe`, `disconnect`. Responses carry the request `id` and either `result` or `error`. Subscriptions push event lines asynchronously on the same connection. This mirrors the existing `termux-api-extended` pattern but with a dynamic port and no Tile knowledge.

### 3. APK: minimal Java foreground service
Java is used because the Termux toolchain on this device has no Kotlin compiler and no `d8`, and the project already standardises on build-from-source with `javac`/`aapt`/`dx`/`apksigner`. The service is headless: no activity UI beyond a permission/start screen. It holds `BLUETOOTH_SCAN`, `BLUETOOTH_CONNECT`, and `FOREGROUND_SERVICE` permissions. It implements only the generic BLE operations above.

*Alternative considered:* Kotlin — leaner for BLE callbacks, but it would add a Gradle/Kotlin toolchain that Termux does not have. The original design chose Kotlin; the transport spike replaced it with Java for this reason.

### 4. Rust arm: `BleSink` trait with an Android TCP implementation
The arm defines a `BleSink` trait (`scan`, `connect`, `read`, `write`, `subscribe`, `disconnect`) and implements it over the bridge protocol. The Tile protocol module (auth, HMAC, channel, ring framing, event decoding) sits above the trait and is testable with a mock sink on Linux. This keeps protocol logic out of the APK and makes the arm testable without hardware.

### 5. Spike first, then full arm
The spike is a throwaway proof, not production code. It validates:
- Termux → `am startservice` → APK binds the chosen port → Rust connects and gets a JSON response.
- APK can scan and connect to a Tile.
- The Tile handshake (auth/channel) succeeds and a ring command reaches the device.

Only after both pass does the production arm get built. The spike code is discarded or kept as a test fixture; it is not shipped as the arm.

### 6. Endpoint discovery via intent argument
The port is chosen by the arm, passed to the APK in the intent, and used immediately. No file, no fixed port, no discovery protocol. If the service is already running on another port, the arm starts a fresh instance or connects to the known port; the spike determines which behavior is reliable.

## Spike outcomes

### Transport spike (2026-10-28)

Environment: Pixel 7 Pro, Android 17 (SDK 37), Bluetooth on. The bridge APK is
Java, built and installed with the `apk-dev` loop. The bundled `android.jar`
predates the three-argument `Service.startForeground` overload and LambdaMetafactory,
so the service invokes the typed overload reflectively and uses named inner classes
rather than lambdas.

What worked:

- The service binds `127.0.0.1:<port>` from the intent extra and echoes one JSON
  line per request. A probe that picked a free port, started the service, and
  connected over loopback got the expected `{"id":1,"ok":true,"echo":...}` reply.
- `am start-foreground-service` from `adb shell` starts the service even when the
  app has never run.
- Starting the launcher activity first, then running `am startservice` from Termux,
  also succeeds. The service promotes itself with `startForeground` and survives
  the activity going to the background.

What failed:

- `am startservice` from Termux alone is rejected on Android 12+ with
  `Background start not allowed: ... from uid=2000 pkg=com.android.shell` when the
  target app is not already foreground. This is the exact blocker the spike was
  meant to find.
- The Termux `am` wrapper does not implement `start-foreground-service`; it prints
  its help text instead.

Chosen fallback: the arm starts a bridge entry activity with the port extra, and
that activity starts the foreground service itself (then finishes). This is a
single Termux `am start` and needs no adb. The current probe uses the two-step
activity-then-`startservice` form; the production APK will fold the start into the
activity. If activity start is ever blocked, `adb shell am start-foreground-service`
is the backup, and `adb` is already available on this device.

Remaining risk: Android may restrict background activity starts as well. The spike
observed it working from Termux, but the production path must verify it again and
report a clear error if the platform refuses both paths.

### Tile protocol spike (2026-10-29)

Environment: same Pixel 7 Pro / Android 17. Bridge commands used: `scan`,
`connect`, `subscribe`, `read`, `write`, `disconnect`. The Rust probe lives in
`arms/tile` (built as `target/debug/tile`) and reads the account key file written
by `tile-bridge/spike/get-tile-keys.mjs`.

Model tested: **car Keys**, account Tile ID `87f80def0d798be3` (16-byte base64
`authKey` from the Tile account). One model only; no other Tile model was
available to test.

What worked end-to-end:

- **Discovery by TILE_ID, not by MAC.** The Tile advertises a rotating resolvable
  BLE address on every scan. The probe scans for FEED-service devices, connects to
  each, reads `TILE_ID_CHAR`, and keeps the device whose value equals the account
  Tile ID. The same physical Tile appeared as `00:9E:ED:90:7C:3C`,
  `19:22:15:54:10:BF`, `37:76:D4:1D:4D:B2`, `2D:21:99:A1:05:13`,
  `1C:C5:A8:CC:47:6E`, and `3C:9E:EC:84:57:BC` across runs. Any production arm
  must rediscover the address each time and must not cache the MAC.
- **Handshake completed.** TDI summary `010f`; TDI ID payload
  `020318fcc06a6cab6c`; authenticate response carried `randT`/`sresT`; channel
  opened on prefix `02`; derived `authKeyHmac` was accepted (READY received).
- **READY**: `max_payload=14`, `features=2dde2213`, nonce B zero. The feature
  bitmap advertises TDG but not TFC/TSD.
- **Ring reached the Tile and was acknowledged.** The probe sent the song/ring
  frame `020103` and the Tile replied with TOA prefix `12` (TDG diagnostics),
  then TOA prefix `7` payload `02` — `TOA_SONG_RSP_PLAY_OK` — and a TKA
  heartbeat. The heartbeat was answered with prefix `8`, payload `03`.

What failed / limitations:

- **Connect timeouts while the screen dozed.** Several runs failed with
  `connect_timeout` or `service_discovery_failed` when the device screen was off
  or the app had just been force-stopped. Keeping the screen awake and waiting
  ~2 s after activity start made connections reliable. Production should treat a
  connect timeout as retryable and keep the activity awake while bridging.
- **Account ID vs TDI ID.** The `TILE_ID_CHAR` value equals the account Tile ID
  (`87f80def0d798be3`), but the TDI ID payload is a different value
  (`020318fcc06a6cab6c`). Do not compare the two; use only the GATT read for
  discovery.
- **TFC/TSD absent.** The Tile does not advertise TFC or TSD, so the probe used
  the TDG branch and omitted the duration byte. The ring payload is three bytes
  (`02` play, volume `03` HIGH); adding a duration byte would be wrong for this
  model.
- **No pre-auth vs auth-key verification failure observed.** The 16-byte key was
  accepted on every successful run; a wrong key was not tested against hardware.

## Risks / Trade-offs

- **Tile protocol drift** → The protocol is reverse-engineered and may not match the user's Tile models. Mitigation: spike against the user's actual Tiles before building the full arm; if a model fails, document it and scope the arm to supported models.
- **Android background-service restrictions** → Android 12+ restricts starting foreground services from the background. Termux may not be allowed to start the service directly. Mitigation: spike this exact path first; fallback is a user-started service or a bound activity the user taps once.
- **BLE permission prompts** → The APK needs runtime BLE permissions on Android 12+. Mitigation: the APK's first launch requests permissions; the arm detects a permission failure from the bridge and prints a clear message.
- **Dynamic port + intent race** → The APK may not be ready when the arm connects. Mitigation: the arm retries the connection briefly with a short timeout, then fails with a clear message.
- **APK distribution** → Sideloading is required. Mitigation: the skill documents the APK source/build and install step; `octx` does not auto-install it in v1.
- **Two codebases** → The APK is a separate build artifact. Trade-off accepted because Rust cannot access BLE hardware on Android without a native bridge.
- **No Tile protocol in APK** → The bridge cannot interpret Tile bytes. This is intentional; it keeps the APK reusable and the protocol testable in Rust.
