# X32 OSC remote protocol and the X32-Edit 4.4.1 session: implementable spec (X002)

Status: research output for X002, 2026-11-01. This is the reference for `crates/x32-proto` (OSC codec + UDP 10023
server, discovery, subscriptions, meters) and for the node/get/set surface `crates/x32-model` must answer.

Confidence tags:
- **[LIVE]**: observed on this Mac against unmodified X32-Edit 4.4.1 with `tools/protocol-probe/fake_x32.py`
  (logs in `tools/protocol-probe/captures/`).
- **[RE]**: read from the X32-Edit 4.4.1 arm64 binary (`otool -tV`, symbol names are not stripped:
  `ConnectPage::checkAndConnectDevice`, `OscSub::run`, `OscSub::send_metersrequest`, `OscSub::send_formatsubscribe`,
  `osc::OscCom::run/handleMessage/check_node_request/broadcastDevice/findDevice/sendTimeToMixer`). Instruction
  addresses are given so the reading can be re-checked. Behaviour, not just strings.
- **[DOC]**: P.-G. Maillot, *Unofficial X32/M32 OSC Remote Protocol*, edition "4.02-01 (Jan 12, 2020)", applies to
  FW 4.0+. Page numbers are the document's own page numbers.
- **[EMU]**: Maillot's X32 emulator `X32.c` v0.88 (FW "4.06"), github.com/pmaillot/X32-Behringer. Useful for exact
  reply bytes; it is incomplete (no /batchsubscribe, /formatsubscribe, /subscribe; /renew is a no-op).
- **[DERIVED]**: inferred from the above, not seen on the wire. Verify before relying on it.

All OSC integers and floats on the wire are **big-endian**, except inside meter/subscription blobs, whose payload is
**little-endian** (native ARM/x86 order).

---

## 0. Summary for implementers

| What | Rule |
|---|---|
| Transport | UDP, server port **10023**, OSC 1.0 messages (no bundles seen from X32-Edit). Reply to the request's source ip:port. Bind `0.0.0.0` so broadcast discovery arrives. |
| Discovery | X32-Edit sends `/xinfo` (12 B, `,` empty tag string) to **255.255.255.255:10023 every 2 s** while not connected [LIVE]. Reply `/xinfo ,ssss <ip> <name> <model> <fw>` [DOC][EMU][LIVE]. |
| Firmware gate | X32-Edit 4.4.1 refuses ("Incompatible Mixer Firmware!") unless fw[0] >= '4' and (fw[2] > '0' or fw[3] >= '5'), i.e. **>= 4.05** for 4.x. Report `"4.06"` (current X32 FW is 4.06/4.13). [RE] |
| Connect | No handshake reply is needed: X32-Edit marks itself connected after a valid `/xinfo` reply, then subscribes `hidden/states`, `hidden/solo`, `hidden/prefs`, sends `/-action/setclock`, asks Synchronize (Mixer -> PC = `/showdump` + one `/node` per node, stop-and-wait), and subscribes meters 0, 16, 5, 2, 6. [RE] |
| Keep-alive (client) | `/xremote` every ~2 s; `/renew ,s <alias>` every ~2 s per active subscription; full re-subscribe after 6 renews (meters) or after 2 s without `hidden/states`. [RE] |
| Watchdog (client) | X32-Edit drops the connection ("Lost connection!") if **no `hidden/states` blob arrives for 10 s**. That blob must be exactly **204 bytes**. Nothing else feeds the watchdog. [RE] |
| Expiry (server) | `/xremote`, `/subscribe`, `/formatsubscribe`, `/batchsubscribe`, `/meters` each live **10 s** unless renewed. [DOC] |
| `/node` | Reply `node ,s "/<path> <values...>\n"`. Must answer **every** request: X32-Edit re-sends the same `/node` every 500 ms until a reply whose text starts with `/<path>` arrives. [RE] |
| Meters | `/batchsubscribe ,ssiii meters/N /meters/N a b tf` from X32-Edit (alias has **no leading slash** and is the reply address). Blob = BE size, LE int count, count LE float32 (or packed int16 for 15/16). 50 ms x tf. [RE][DOC] |

---

## 1. Transport and OSC encoding

- UDP only. The console listens on 10023 and replies to the client's source address/port. [DOC p.6]
- X32-Edit uses **one** unconnected UDP socket on an ephemeral port (`*:51072` in the capture) for discovery,
  control, subscriptions and meters. [LIVE: `lsof` + captures]
- X32-Edit's OSC writer is oscpack (`osc::OutboundPacketStream`, `osc::ReceivedMessage`; its exception strings are
  in the binary). oscpack always writes a type tag string, so even argument-less requests carry `,\0\0\0`, e.g.
  `/xinfo\0\0,\0\0\0` (12 bytes). One exception: `OscCom::broadcastDevice` writes the raw 8 bytes `/xinfo\0\0` (no type
  tags) with `juce::DatagramSocket::write`; it was the first packet of the session [LIVE session1 t=10.2 s][RE 0x473364].
- The console accepts messages without a type tag string (OSC 1.0 "older implementation" rule) [DOC p.11]; the
  simulator must too.
- Type tags used by the console and X32-Edit: `i` int32, `f` float32, `s` string (NUL-terminated, padded to 4),
  `b` blob (BE int32 size + bytes padded to 4). Nothing else. [DOC p.11]
- Parameter values: floats are normalised 0.0..1.0 on the wire (the console quantises to its step table); enums may be
  sent as `,i` index or `,s` name; booleans are enum `{OFF,ON}` = `0/1`; bitmaps (`%int`) are ints. [DOC p.11-14]
- X32-Edit's receive parser rejects malformed OSC ("unterminated address pattern", "type tags were not terminated",
  "unknown type tag", "message size must be multiple of four"), so every reply must be well-formed and 4-aligned. [RE]
- Exception: `/node` replies are addressed `node` (no leading `/`) [DOC p.52][EMU]; X32-Edit dispatches on it anyway.

## 2. Discovery

### 2.1 What X32-Edit sends [LIVE][RE]

```
[ 10.226s] <- 192.168.20.130:51072 len=8  /xinfo (no type tags)          # broadcastDevice(): once
[ 17.227s] <- 192.168.20.130:51072 len=12 /xinfo ,                      # OscSub::run(): every ~2.0 s
[ 19.247s] <- 192.168.20.130:51072 len=12 /xinfo ,
...
(datagrams from 192.168.20.130:51072 now addressed to 255.255.255.255)   # session2-discovery.log
```

- Destination: **255.255.255.255:10023** only (no subnet-directed broadcast, no loopback). [LIVE, IP_RECVDSTADDR]
- Cadence: `OscSub::run` ticks every ~51 ms; when `now - last >= 2000 ms` it sends `/xremote` if connected,
  otherwise `/xinfo` (0x475974..0x4759b8). [RE] Observed 2.0-2.06 s. [LIVE]
- The UdpConnection target changes when the user enters an IP: `OscCom::findDevice(ip)` re-initialises the socket
  to that address, after which `/xinfo` probes go unicast to it. [RE 0x4736ec] Manual IP entry therefore works without
  broadcast (useful when the simulator runs on 127.0.0.1).
- X32-Edit did **not** auto-connect when our reply arrived; the user must pick the console in Setup -> Connection
  (it lists `MODEL`, `IP`, `NAME`, `FW` from the reply, `OscCom::handleMessage` 0x471d18..0x47200c) and press
  Connect, or answer the "Connect to NAME: x, IP: y" box. [LIVE: no further traffic for 15 min][RE]

### 2.2 Replies [DOC p.10-12][EMU][LIVE]

| Request | Reply | Example |
|---|---|---|
| `/xinfo` | `/xinfo ,ssss <ip> <name> <model> <fw>` | `/xinfo ,ssss "192.168.1.62" "X32-02-4A-53" "X32" "4.06"` |
| `/info` | `/info ,ssss <server_version> <server_name> <model> <fw>` | `/info ,ssss "V2.07" "osc-server" "X32" "4.06"` (EMU uses V2.07; DOC shows V2.05) |
| `/status` | `/status ,sss <state> <ip> <name>` | `/status ,sss "active" "192.168.0.64" "osc-server"` |

- Model strings: `X32`, `X32RACK`, `X32C`, `X32P`, `X32CORE`, `M32`, `M32C`, `M32R`. [DOC p.11] Use `X32`.
- `<name>` is `/-prefs/name` (default `X32-<last 3 MAC bytes>`). [DOC p.55]
- Reply from port 10023 to the probe's source port (fake did this; X32-Edit accepted it). [LIVE]
- X32-Edit 4.4.1 only sends `/xinfo`; it never sent `/info` or `/status` (both strings exist; `/status` is referenced
  near the sync code). Answer all three anyway.

### 2.3 Firmware check [RE 0x423744..0x423770]

`ConnectPage::checkAndConnectDevice` reads the FW string of the selected device:
`if (fw[0] < '4' || (fw[2] <= '0' && fw[3] < '5')) -> "Incompatible Mixer Firmware! Please update to latest version"`.
So `4.06` passes, `4.04` and `3.x` fail. The fake reports `4.06` (also Maillot's emulator value).

## 3. Connect sequence of X32-Edit 4.4.1 [RE]

From `ConnectPage::checkAndConnectDevice` (0x423458) and the code it calls. Order of messages the console receives:

| # | Message from X32-Edit | Notes |
|---|---|---|
| 1 | `/formatsubscribe ,s s{22} iii hidden/states <22 paths> 0 0 4` | paths in §6.3; tf 4 -> one blob per 200 ms |
| 2 | `/formatsubscribe ,ssiii hidden/solo /-stat/solosw/** 1 80 20` | 80 solo switches, every 1 s |
| 3 | (waits 1 s) `/formatsubscribe ,s s{15} iii hidden/prefs <15 paths> 0 0 10` | every 500 ms |
| 4 | some parameter sets via `Cparam::getOscMessage` (not identified) | [DERIVED] probably local prefs |
| 5 | `/-action/setclock ,s "YYYYMMDDhhmmss"` | `OscCom::sendTimeToMixer`, local time, `%04d%02d%02d%02d%02d%02d` |
| 6 | dialog "Synchronize (recommended)": **Mixer -> PC** / **PC -> Mixer** / Cancel | user choice |
| 7a | Mixer -> PC: `/showdump`, then one `/node ,s <path>` per node, stop-and-wait | §5.3 |
| 7b | PC -> Mixer: `/ ,s "<node line>"` for every node (~2127, progress 0..0x84e) | each echoed by the console |
| 8 | `/batchsubscribe ,ssiii meters/0 /meters/0 x x tf`, then `meters/16`, `meters/5` (args 3 0), `meters/2`, `meters/6` (args = selected strip) | `subscribeDefaultMeters` |
| 9 | steady state: `/xremote` every 2 s, `/renew ,s <alias>` every 2 s per subscription, plus any sets/gets the user makes | §4 |

"Connected" is a local flag set at step 1 (`strb #1, [x25, #0x268]`, 0x4237f4); the console never confirms it. The
window title then shows the device instead of "[Device: (Not Connected)]". What keeps it connected is §4.2.

Note: the live capture of steps 1-9 is still missing because the GUI could not be driven from this session (§10).
`tools/protocol-probe/x32edit_client.py` replays the sequence above and checks a server's answers.

## 4. Keep-alive, renewals and timeouts

### 4.1 Server side [DOC p.9, 74-77][EMU]

- `/xremote` (no args): for 10 s, every parameter change made by the surface or **another** client is sent to this
  client as a normal set message (`<path> ,<tag> <value>`). The changing client itself gets no echo (it already knows).
  Maillot's emulator keeps 4 clients and uses 11 s; DOC says max four clients, 10 s.
- `/subscribe`, `/formatsubscribe`, `/batchsubscribe`, `/meters`: each lives 10 s; `/renew ,s <name>` restarts the
  10 s; `/renew` without args renews all; a renew after expiry has no effect. [DOC p.74,76]
- `/unsubscribe ,s <name>` stops one, `/unsubscribe` stops all. [DOC p.77] X32-Edit uses `,s meters/15` when the RTA
  closes (`ChannelEq`, `RtaWindow::closeButtonPressed`). [RE]
  On quit X32-Edit sends `/unsubscribe` with no arguments (20 bytes, `,` tag), even when it was never connected:
  `[641.344s] <- 192.168.20.130:51072 len=20 /unsubscribe ,` (session3.log). [LIVE] Treat it as "drop this client"
  (subscriptions and `/xremote`).

### 4.2 X32-Edit side (`OscSub::run`, 0x4756a8..0x475b30) [RE]

- Loop period ~51 ms (`cmp w8, #0x33`).
- For each of the 35 subscription slots (§6.2) that is active, when `now - last >= 2001 ms`:
  - counter < 6: send `/renew ,s <alias>` (alias table §6.2, e.g. `meters/0`, `hidden/states`), counter++;
  - counter >= 6: meters slots 0..16 send the full `/batchsubscribe` again; other slots send `/renew`; counter reset.
  So meters are fully re-requested about every 12 s even when renews work.
- Every 2000 ms: `/xremote` if connected, else `/xinfo`.
- Watchdog: `[x19,#0x220]` is the time of the last **`hidden/states`** blob (stored only in that handler,
  0x471840). If it is >= 2001 ms old, X32-Edit re-sends `/formatsubscribe hidden/states` and `hidden/solo`; if it is
  >= 10001 ms old it calls `goOffline()` and shows "Lost connection! Try to reconnect?" (or "Auto reconnect is
  active."). **The simulator must therefore keep streaming `hidden/states` (204-byte blob) at the requested rate.**

## 5. Get/set, nodes

### 5.1 Leaf get/set [DOC p.8-14][EMU]

| Operation | Client sends | Console |
|---|---|---|
| Get | `/ch/01/mix/fader` (no args, or `,` only) | replies `/ch/01/mix/fader ,f 0.75` to the requester |
| Set | `/ch/01/mix/fader ,f 0.75` | applies; no reply to the sender; forwards to other `/xremote` clients (EMU: only if the value changed) |
| Multi-arg set | `/ch/01/eq/1 ,ifff 2 0.265 0.5 0.4648` | sets t/f/g/q of the node in order; only `i`/`f` combos are valid on X32 (a node address + `,s` means something else, see 5.2) [DOC p.12 fn.7] |
| Enum | `/ch/01/gate/mode ,s GATE` or `,i 3` | both accepted |

Get of a node-level address with no args (e.g. `/ch/01/eq/1`) returns the composite type in EMU (`,ifff`). [EMU]

### 5.2 `/` (node set, text) [DOC p.78]

`/ ,s "<path> <v1> <v2> ..."` sets the first N fields of a node from text in display units (`"/ch/01/mix/fader -5"`,
`"ch/01/config newname 10 CY 1"`; leading `/` optional; partial lists allowed). Values snap to the nearest legal step.
The console **echoes the `/` message back** to the sender (flow control). X32-Edit uses this for PC -> Mixer sync.

### 5.3 `/node` (node get, text) [DOC p.52, 78-85][RE]

- Request `/node ,s "ch/01/config"` (X32-Edit sends the path **without** leading `/`; `OscCom::run` 0x46f4e8
  passes `path+1`). Reply: address `node`, `,s`, text `"/ch/01/config \"Kick\" 1 RD 1\n"`: the node path with leading
  `/`, then the values exactly as in a `.scn` line, terminated by `\n`.
- The node set and value formatting are those of scene files: Rivers.scn lines are valid replies (fake_x32.py answers
  2134 nodes from it). The node list is in DOC p.79-85; `X32ds_node.h` in Maillot's repo has 2281 node paths
  including `/-prefs`, `/-stat`, `/-show`, `/-libs`, `/-usb`, `/-urec`, `/-action`.
- Single-leaf form: `/node ,s "-prefs/rta/visibility"` returns one value line. [EMU 0.70]
- **Stop-and-wait** [RE 0x46f4cc..0x46f678, `check_node_request` 0x4731dc]: X32-Edit keeps one `/node` outstanding,
  marks it pending, busy-waits, and re-sends the same request every **500 ms** until a `node` reply whose text
  begins with the requested path (`memcmp(reply+1, request+12, strlen(path))`) arrives. An unknown node therefore
  stalls the sync forever unless answered; the fake answers `node ,s "/<path>\n"` for unknown paths.
- Mixer -> PC iterates X32-Edit's node list; expect ~2100 requests (PC -> Mixer progress runs to 0x84e = 2126).
  The exact list (and whether it includes `/-libs/...`, `/-show/...`) is an open item for the live capture.

### 5.4 `/showdump` [DOC p.53-54][EMU]

Reply: one or more `node ,s` lines, first `"/-show/showfile/show \"<name>\" 0 0 0 0 0 0 0 0 0 0 \"<fw>\"\n"`, then one
line per existing cue, scene and snippet:
```
node ,s /-show/showfile/cue/000 100 "CCC" 0 -1 -1 0 1 0 0
node ,s /-show/showfile/scene/001 "AAA" "aaa" %111111110 1
node ,s /-show/showfile/snippet/000 "Aaa" 1 1 0 32768 1
```
X32-Edit sends `/showdump` at the start of Mixer -> PC and waits up to ~500 ms (`WaitableEvent::wait(500.0)`,
0x46f390) before continuing. [RE]

## 6. Subscriptions

### 6.1 Commands [DOC p.8-9, 74-77]

| Command | Args | Result |
|---|---|---|
| `/subscribe` | `,s[i] <path> [tf]` | periodic normal reply `<path> ,<tag> <value>`, 200 updates / 10 s at tf 0-1, 50 ms x tf |
| `/formatsubscribe` | `,s s.. iii <alias> <path>... <i0> <i1> <tf>` | periodic blob addressed `<alias>`; `*` digits in a path iterate i0..i1 (`/ch/**/mix/on 6 9` -> ch 06..09; `/dca/*/on`) |
| `/batchsubscribe` | `,ssiii <alias> <meter path> <a> <b> <tf>` | periodic meter blob addressed `<alias>`; a/b are the meter's own args (0 if none) |
| `/renew` | `[,s <alias or path>]` | restart the 10 s window (all if no arg) |
| `/unsubscribe` | `[,s <alias>]` | stop one / all |

`tf`: interval 50 ms x tf, tf outside 1..99 means 1 (DOC p.16 table: tf 40 -> 5 updates, 80-99 -> 3).

**formatsubscribe blob** [DOC p.74-77]: `<alias> ,b <BE int32 size> <LE int32 len> <values>` where each value is a
LE int32/float32, and strings are **32-byte fixed** NUL-padded fields. In DOC's example (`/testme`, 4 mutes) the LE
int is 20 = the payload size in bytes including itself. X32-Edit does not read that int; it checks the BE size.

### 6.2 X32-Edit alias table (`0x101036580`, 35 entries, used as OSC addresses of the replies) [RE]

| idx | alias | request | sent when |
|---|---|---|---|
| 0..16 | `meters/0` .. `meters/16` | `/batchsubscribe ,ssiii meters/N /meters/N a b tf` | §7.3 |
| 17, 18 | `chnfaderL`, `chnfaderR` | (no sender found in 4.4.1) | unused |
| 19..25 | `chnpage/0` .. `chnpage/6` | (no sender found) | unused |
| 26 | `hidden/states` | `/formatsubscribe` 22 paths, 0 0, tf 4 | connect, and re-sent by the watchdog |
| 27 | `hidden/prefs` | `/formatsubscribe` 15 paths, 0 0, tf 10 | connect |
| 28 | `hidden/solo` | `/formatsubscribe ,ssiii hidden/solo /-stat/solosw/** 1 80 20` | connect, watchdog |
| 29..34 | `usb/dirnames1..6` | `/formatsubscribe ,ssiii usb/dirnamesK /-usb/dir/***/name <first+1> <last+1> 20` | Recorder page USB browser |

Aliases have **no leading slash**; replies must use them verbatim as the address (X32-Edit dispatches on them).

### 6.3 Blob layouts X32-Edit parses [RE]

Offsets are inside the blob payload (after the BE size). `+0` is the LE length int, unused by X32-Edit.

**hidden/states** (handler 0x470f70; rejected unless BE size == **204**):

| off | path | type |
|---|---|---|
| +4 | `/-stat/tape/state` | int |
| +8 | `/-usb/path` | string[32] |
| +40 | `/-usb/title` | string[32] |
| +72 | `/-stat/tape/etime` | int |
| +76 | `/-stat/tape/rtime` | int |
| +80 | `/-stat/aes50/state` | int |
| +84 | `/-stat/aes50/A` | string[32] |
| +116 | `/-stat/aes50/B` | string[32] |
| +148 | `/-show/prepos/current` | int |
| +152 | `/-stat/usbmounted` | int |
| +156 | `/-usb/dir/dirpos` | int |
| +160 | `/-usb/dir/maxpos` | int |
| +164 | `/-stat/xcardtype` | int |
| +168 | `/-stat/xcardsync` | int |
| +172 | `/-stat/rtasource` | int |
| +176 | `/-stat/talk/A` | int |
| +180 | `/-stat/talk/B` | int |
| +184 | `/-stat/osc/on` | int |
| +188 | `/-stat/keysolo` | int |
| +192 | `/-stat/urec/state` | int |
| +196 | `/-stat/urec/etime` | int |
| +200 | `/-stat/urec/rtime` | int |

4 + 18 x 4 + 4 x 32 = 204. Values are ints (enum indices) clamped by X32-Edit to each parameter's range.

**hidden/prefs** (handler 0x471848 -> `OscSub::set_prefs(data+4, size/4-1)`, ignored unless count == **15**,
so BE size 64): LE ints in this order: `/-prefs/clockrate`, `clocksource`, `scene_advance`, `safe_masterlevels`,
`clockmode`, `show_control`, `haflags`, `hardmute`, `dcamute`, `invertmutes`, `remote/ioenable`, `rta/source`,
`rta/pos`, `rta/det`, `rta/options` (table at 0x101036818).

**hidden/solo** (`set_solostates(data+4)`, reads 80 LE ints): `/-stat/solosw/01..80` (01-32 ch, 33-40 aux, 41-48
fxrtn, 49-64 bus, 65-70 mtx, 71 LR, 72 M/C, 73-80 DCA [DOC /-stat/solosw]). BE size 324.

**usb/dirnamesK**: `(last-first+1)` x string[32] of `/-usb/dir/NNN/name`, via `set_usbdirnames`. [RE][DERIVED size]

## 7. Meters

### 7.1 Requests [DOC p.16][RE]

- Direct: `/meters ,s[i[i]][i] /meters/N [args] [tf]` (DOC writes `meters/N` without slash in one example; EMU
  matches the string after the type tags against `/meters/N`).
- X32-Edit always uses `/batchsubscribe ,ssiii meters/N /meters/N a b tf` (`OscSub::send_metersrequest`, 0x476480):
  - N == 5: `a = 3, b = 0`. Otherwise `a = b = <global at [[..0xd0]+0x630]+0x50 -> +0x5c>`, which is the selected
    strip index used by `/meters/6` [DERIVED].
  - `tf = <meter-speed preference> + 1` (a separate preference is used for N == 15, the RTA). Default preference
    value not yet known; with 0 the rate is the full 50 ms.
- Rate: one blob per 50 ms x tf for 10 s, renewed as in §4.2. Console may slow down under load. [DOC p.16]

### 7.2 Blob format [DOC p.16][EMU Xprepmeter]

```
<alias>\0.. ,b\0\0 <BE int32: blob size = 4*(n+1)> <LE int32: n> <n x LE float32 or packed int16 pairs>
```
DOC example, `/meters/6` channel 17: `2f6d65746572732f360000002c6200000000001404000000` + 4 LE floats
(`fd1d2137 fdff7f3f 0000803f 6ebbd534`). Float meter values are linear amplitude, 1.0 = 0 dBFS, up to 8.0 (+18 dBFS).
Gain-reduction meters are 1.0 = no reduction. [DOC p.16]

### 7.3 Meter IDs and which X32-Edit uses

| N | words | contents (DOC p.17-19) | X32-Edit 4.4.1 requests it from [RE] |
|---|---|---|---|
| 0 | 70 | 32 ch, 8 aux, 8 fxrtn (4x2), 16 bus, 6 mtx (DOC says "not used for X32-Edit": outdated) | connect (default set) |
| 1 | 96 | 32 ch, 32 gate GR, 32 dyn GR | Meter window, page 1 (`MeterModule`, `showMeterWindow`) |
| 2 | 49 | 16 bus, 6 mtx, LR (2), M/C, 16 bus dyn GR, 6 mtx dyn GR, LR GR, M/C GR | connect (default set); Meter page 2 |
| 3 | 22 | 6 aux sends, 8 aux returns, 8 fx returns | Meter page 3 |
| 4 | 82 | 32 in, 8 aux ret, 16 outputs, 16 P16, 6 aux sends, 2 AES, 2 monitor | Meter page 4 |
| 5 | 27 | 16 channel meters (bank a: 0 ch1-16, 1 ch17-32, 2 aux/fx, 3 bus), 8 group meters (bank b: 1 bus1-8, 2 bus9-16, 3 mtx), LR (2), M/C | connect, args `3 0` |
| 6 | 4 | strip a (0..71): pre-fade/post-trim, gate GR, dyn GR, post-fade | connect; channel selection (`ChannelSection`, `MainContentComponent`) |
| 7 | 16 | bus send meters 1-16 | not referenced |
| 8 | 6 | matrix send meters 1-6 | not referenced |
| 9 | 32 | per FX slot: 2 send + 2 return | `ChannelSection` (FX views) |
| 10 | 32 | FX-specific (dual/stereo de-esser, fair comp, ...) | `ChannelSection` |
| 11 | 5 | Mon L, Mon R, talk A/B level, threshold/GR, osc level | Monitor window |
| 12 | 4 | recorder in L/R, playback L/R | Recorder window |
| 13 | 48 | 32 ch, 8 aux, 8 fxrtn | not referenced |
| 14 | 80 | FX-specific (precision limiter, combinator, fair comp) | `ChannelSection` |
| 15 | 50 | RTA: 100 LE int16 dB x 256 (-128..0, 0 = clip) at the 100 frequencies 20 Hz..18.66 kHz listed in DOC p.19; also GEQ FX | RTA window, `ChannelEq::initeq`, `Cfxgeq::initRta`; unsubscribed on close |
| 16 | 48 | 88 LE int16 gains /32767 (32 gate, 32 comp, 16 bus comp, 6 mtx comp, LR, M/C) in 44 words, then 8 automix int16 log2(gain)*256 in 4 words | connect (default set) |

EMU sends the same word counts (`Xprepmeter(N, words, ...)`), all zeros. The /meters/9, 10, 14 contents depend on the
FX type and need X004/X005 detail.

Implementation (X013): `crates/x32-proto/src/meters.rs` (`encode`, word order per bank in its module doc) fed by
`x32_engine::meters::LevelBank`. Choices where DOC is silent: input strips meter pre-fader, bus/mtx/LR/M/C
post-fader; `/meters/13` repeats the `/meters/0` input part; `/meters/5` bank b = 0 reads silence.

RTA source (X039) [RE: X32-Edit 4.4.1 `RtaModule::setrtasource` 0x100383054, `ChannelEq::setrtasource`
0x1004581e8, `Cfxgeq::setRtaSource` 0x1003a52b8]: X32-Edit computes the source itself, stores it in
`/-stat/rtasource` (0..195) and sends `/-action/setrtasrc <v>`. `v = s + 98 * post`; `s` 0..71 = strip in
`/-stat/selidx` order, 72 = monitor (solo) bus, 74 + 2k + side = GEQ in FX slot k (A/B), 90 + k = stereo GEQ in
slot k (73 unused). `post` = `/-prefs/rta/pos` POST for the RTA window, "not pre EQ" (`/-stat/rtaeqpre` off) for
the channel EQ overlay, `rtageqpost` for GEQ pages. From `/-prefs/rta/source` (-1..73): 0 = selected strip
(`/-stat/selidx`), 1 = monitor (power-on default), 2..73 = strip `source - 2`, -1 = keep the current source;
options bit 5 ("Solo Priority") with a solo active forces the monitor. The simulator
(`x32_engine::rta::RtaControl`) applies `/-action/setrtasrc` and re-derives `/-stat/rtasource` from the prefs and
selection when they change; `/meters/15` is a 100-band 1/10-octave analysis (`10 kHz * 2^((k-90)/10)`: exactly
the DOC list 20 Hz .. 18.66 kHz rounded) of that source (strips: PRE = `<-EQ` tap, POST = `EQ->`).
X039 word choices: `/meters/4` P16 = `/outputs/p16` patch, AES = AES/EBU out, monitor = the monitor node (X038);
`/meters/11` = monitor L/R, talkback internal / external mic, oscillator (X038 generator); `/meters/12` =
`/outputs/rec` L/R, USB player (aux in 7/8); `/meters/9` sends = the FX node's selected input; `/meters/10` and
`/14` are split evenly over the 8 FX slots (4 and 10 words per slot) [L], written by FX models through
`x32_engine::meters::FxMeterWords`; `/meters/16` automix = `meters::automix_cell` (X03B).

## 8. Library and data operations [DOC p.43-54][EMU][RE]

X32-Edit has one sender per command (`OscCom::send_load_command(const char*, int, int, int)`,
`send_save_command(const char*, int, const char*, const char*, int)`, `send_copy_command(const char*, int, int, int)`,
`send_delete_command(const char*, int)`, `send_rename_command(const char*, int, const char*, const char*)`).

| Command | Args | Reply (to sender) |
|---|---|---|
| `/copy` | `,sii[i] <type> <src> <dst> [mask]`; type `scene`, `libchan`, `libfx`, `librout`, `libmon` (no snippets); libchan mask = scope bits | `/copy ,si <type> 1` (0 = failure) |
| `/add` | `,sis cue <number> <name>` (number 1.0.0 -> 100, 12.5.2 -> 1252) | `/add ,si cue 1` |
| `/save` | `scene ,siss <idx> <name> <note>`; `snippet ,sis <idx> <name>`; `libchan ,sisi <idx> <name> <ch 0..71>`; `libfx ,sisi <idx> <name> <slot 0..7>`; `librout`/`libmon ,sis <idx> <name>` | `/save ,si <type> 1` |
| `/load` | `,si[i[i]] <type> <idx> [target] [scope]` (libchan target 0..71 + scope bits 0 HA, 1 config, 2 gate, 3 dyn, 4 EQ, 5 sends; libfx target 0..7) | `/load ,si <type> 1` |
| `/rename` | `,sis <type> <idx> <new name>` | `/rename ,si <type> 1` |
| `/delete` | `,si <type> <idx>` | `/delete ,si <type> 1` |

- Indices are 0..99. The status may be returned before the operation completes. [DOC fn.40-42]
- x32-sim (X015, `apps/x32-sim/src/library.rs`): a cue exists when its `numb` is not 0 (what X32-Edit's show writer
  and `/showdump` list); cues are kept sorted by number at positions 000.. without gaps. `/load cue N` and
  `/-action/gocue N` recall the cue's scene, then its snippet; `/-action/goscene|gosnippet N` recall that slot;
  every recall sets `/-show/prepos/current`. Recalls are pushed to every `/xremote` client including the requester.
- A `/save scene` also changes `/-show/showfile/scene/NNN/name|notes|hasdata`, which the console pushes to `/xremote`
  clients (EMU does this).
- Libraries: `/-libs/{ch,fx,r,mon}/001..100/{pos,name,type,flags,hasdata}`. [DOC p.48-49]
- Shows: `/-show/showfile/show/{name,inputs,mxsends,mxbuses,console,chan16,chan32,return,buses,lrmtxdca,effects}`,
  `/-show/showfile/{cue,scene,snippet}/000..099/...`, `/-show/prepos/current`. [DOC p.44-49]

## 9. Console status namespaces [DOC p.55-73][EMU X32PrefStat.h]

Normal leaf get/set + `/node` apply to all of these. The parts X32-Edit touches directly are the 37 paths of §6.3.

- `/-prefs/...`: console preferences (`style`, `bright`, `lcdcont`, `ledbright`, `lamp`, `lampon`, `clockrate` 48K/44K1,
  `clocksource`, `confirm_*`, `viewrtn`, `selfollowsbank`, `scene_advance`, `safe_masterlevels`, `haflags`, `autosel`,
  `show_control` CUES/SCENES/SNIPPETS, `clockmode`, `hardmute`, `dcamute`, `invertmutes`, `name`, `rta/*`, `ip/*`,
  `remote/*`, `card/*`, `iQ/01..16/*`, ...). `/-prefs/name` also changes `/xinfo` and `/status` names (EMU 0.76).
- `/-stat/...`: surface/UI state (`selidx` 0..71, `chfaderbank`, `grpfaderbank`, `sendsonfader`, `bussendbank`,
  `eqband`, `solo` (read-only any-solo flag), `keysolo`, `userbank`, `autosave`, `lock` (2 = shutdown in EMU), `usbmounted`,
  `remote`, `rtamodeeq`, `rtageqpost`, `rtaeqpre`, `rtasource`, `xcardtype`, `xcardsync`, `geqonfdr`, `geqpos`,
  `screen/*`, `aes50/*`, `tape/*`, `osc/on`, `talk/A|B`, `urec/*`, `solosw/01..80`, `dcaspill`).
  When a client sets `/-stat/solosw/NN`, the console also updates `/-stat/solo` (EMU comment).
- `/-action/...` (write-only triggers, ,i or ,s): `setip`, `setclock` (X32-Edit sends it, §3), `initall`, `initlib`,
  `initshow`, `savestate`, `undopt`, `doundo`, `playtrack`, `newscreen`, `clearsolo`, `setprebus`, `setsrate`,
  `setrtasrc`, `recselect`, `gocue`, `goscene`, `gosnippet`, `selsession`, `delsession`, `selmarker`, `delmarker`,
  `savemarker`, `addmarker`, `setposition`, `clearalert`, `formatcard`. `/-undo/time` holds the undo checkpoint.
  `/-action/goscene ,i N` is how a scene is recalled from a client (in addition to `/load ,si scene N`).
  The same recalls by MIDI program change (and fader/mute/pan by CC): docs/research/midi.md (X055).
- `/-usb/...` (`path`, `title`, `dir/dirpos`, `dir/maxpos`, `dir/NNN/name`) and `/-urec/...` (X-Live SD recorder).
- Recorder (X051, `x32_sim::record::UsbRecorder`): the simulator follows `/-stat/tape/state`
  (`STOP PPAUSE PLAY RPAUSE REC FF REW`) and `/-stat/urec/state` (`STOP PPAUSE PLAY REC`) as set by X32-Edit's
  Recorder panel: REC records the `/outputs/rec` patch to a WAV in the state dir, RPAUSE / urec PPAUSE pause,
  STOP finalizes; it writes `/-stat/tape/etime` (s), `/-stat/urec/etime` (ms), `rtime` (10 h minus elapsed [L]),
  `/-stat/tape/path|title` (file name) and `/-stat/usbmounted 1`. Playback states return to STOP (not emulated).
  [I: which leaf X32-Edit's Recorder buttons set is inferred from the `hidden/states` layout, not captured live.]

## 10. Live capture (§capture)

### 10.1 What was captured (2026-11-01, this Mac, 192.168.20.130)

- `captures/session1.log`, `session2-discovery.log`, `session3.log`: X32-Edit 4.4.1 launched from
  `fixtures/extracted/X32-Edit.app` (first run, offline, then a scene loaded locally). Only `/xinfo` probes arrived,
  to 255.255.255.255, every 2 s; every probe was answered with `/xinfo ,ssss "192.168.20.130" "X32-SIM" "X32" "4.06"`.
  X32-Edit stayed "[Device: (Not Connected)]": it waits for the user to select the console and press Connect.
  On quit (AppleScript `quit`) it sent one `/unsubscribe` with no arguments to the same broadcast target.
- GUI automation was not possible: `osascript ... System Events` fails with "osascript is not allowed assistive access
  (-1728)", and the desktop was in use by the user. The connect sequence in §3 therefore comes from the binary.

### 10.2 Steps for a human to capture the full session (about 5 minutes)

1. `cd <repo or worktree> && python3 tools/protocol-probe/fake_x32.py --seconds 600 --log-renew | tee tools/protocol-probe/captures/connect-$(date +%Y%m%d-%H%M).log`
   (add `--log-meters` once to see every meter blob; `--ip 127.0.0.1` if no LAN).
2. `open fixtures/extracted/X32-Edit.app`. Within 2 s the log shows `/xinfo` probes and replies.
3. In X32-Edit: **Setup** (top right) -> **Connection**/Connect page. The list should show `X32  192.168.20.130
   X32-SIM  4.06`. Select it and press **Connect** (or answer "Connect to NAME: X32-SIM, IP: ..." with Connect).
   If the list is empty, type the IP (127.0.0.1 or the LAN IP) into the IP field and connect.
4. When asked "Synchronize (recommended)", press **Mixer -> PC** first. Wait for the progress window to finish.
   Record whether it stalls (look for repeating `/node` lines = stop-and-wait retries, and `MISS node ...`).
5. Leave it connected for 30 s (check for "Lost connection!"), then: move ch 1 fader, mute ch 2, open the Meter window
   (pages 1-4), the RTA, Monitor and Recorder windows, select ch 17, change an FX, and save scene 1 in Library.
6. Disconnect, reconnect choosing **PC -> Mixer**, let it finish. Quit X32-Edit, then Ctrl-C the probe (it prints a
   summary of every address received and every unanswered request).
7. Commit the log; update §3 with the observed order and §5.3 with the node list.

## 11. Checklist for `crates/x32-proto` / `x32-sim`

1. Bind UDP `0.0.0.0:10023` (broadcast discovery); accept messages with or without type tags; reply to source.
2. `/xinfo`, `/info`, `/status` with fw `4.06`, model `X32`, name from `/-prefs/name`.
3. Leaf get/set for the whole node tree (X003 schema), enum by int or name, float quantisation to step tables.
4. `/node` text replies in `.scn` formatting for every node; answer unknown nodes too (empty) so X32-Edit never
   stalls; `/` text sets with echo.
5. `/xremote` client table (>= 4 clients, 10 s); push changes to the other clients.
6. Subscriptions: `/formatsubscribe` (with `*` expansion, 32-byte strings), `/batchsubscribe`, `/subscribe`,
   `/meters`, `/renew`, `/unsubscribe`, 10 s expiry, 50 ms x tf. `hidden/states` must be exactly 204 bytes.
7. Meter blobs for 0-6, 9-12, 14-16 with the counts in §7.3 (7, 8, 13 for completeness).
8. `/showdump`, `/copy`, `/add`, `/save`, `/load`, `/rename`, `/delete` with `,si <type> 1|0` status and the
   corresponding `/-show`/`/-libs` updates pushed to `/xremote` clients.
9. `/-action/setclock`, `/-action/goscene|gocue|gosnippet`, `/-stat/solosw` -> `/-stat/solo`.

## 12. Open questions

1. Live order and content of the X32-Edit connect + Mixer -> PC sync (exact `/node` list, whether leaf gets are used,
   what the unidentified `Cparam::getOscMessage` sends after `hidden/prefs`). Needs §10.2.
2. Does X32-Edit need any reply other than `/xinfo` before it lists the console (it never sent `/info`/`/status`)?
3. Default meter-speed preference (the `tf` X32-Edit uses), and the true meaning of `meters/5` args `3 0`.
4. What the real console puts in the formatsubscribe LE length word (DOC's example says total payload bytes) and
   whether it sends string leaves as 32 bytes in all formatsubscribe blobs (DOC p.77 note says yes).
5. Whether the console echoes `/xremote` changes back to the originating client in any case (EMU: no).
6. Exact `/meters/9, 10, 14` layouts per FX type; `/meters/15` when the source is a GEQ FX rather than RTA.

## 13. Sources

- P.-G. Maillot, *Unofficial X32/M32 OSC Remote Protocol*, ed. 4.02-01 (2020-01-12). Copy used:
  https://tostibroeders.nl/wp-content/uploads/2020/02/X32-OSC.pdf (older 1.x/2.x edition also at
  wiki.munichmakerlab.de). Author's site: https://sites.google.com/site/patrickmaillot/x32 .
- P.-G. Maillot, X32 emulator `X32.c` v0.88 and headers (`X32PrefStat.h`, `X32ds_node.h`, ...):
  https://github.com/pmaillot/X32-Behringer (master, fetched 2026-11-01).
- X32-Edit 4.4.1 macOS (Music Tribe), `fixtures/extracted/X32-Edit.app/Contents/MacOS/X32-Edit`, arm64 slice,
  disassembled with `otool -arch arm64 -tV`; pointer tables decoded from `__DATA_CONST,__const` (0x101036580 aliases,
  0x101036698 meter paths, 0x101036768 hidden/states paths, 0x101036818 hidden/prefs paths).
- Live captures: `tools/protocol-probe/captures/*.log` (fake_x32.py, 2026-11-01).
- Method and layout follow wing-simulator `docs/research/protocol.md` (T002).
