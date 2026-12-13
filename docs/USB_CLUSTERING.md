# USB clustering — Synthexis node over wired ADB

Status: design contract settled by Stanley's direction on 2026-12-13
("Keep working on USB clustering"), in the Synthexis-runner era. This
document is the contract the implementation streams build to. It
**supersedes** [`USB_ADB_DETECTION.md`](USB_ADB_DETECTION.md): detection
is now only the first step of bringing a node up, not the whole scope.
No real phone has run this yet — there is no on-device proof, no speed
claim, and no capacity claim until Stanley runs the checklist in
§9 on the HP Stream with a real device. A mock-peer harness
([`../smoke/cluster-mock-peer.sh`](../smoke/cluster-mock-peer.sh))
exercises the routing contract on one host; a mock pass is not a
device pass.

## 1. What a node is

A cluster node is a **full Synthexis runner** — the same
`seedcore-lab --serve` surface that runs on the laptop — running on an
Android phone attached by a **USB data cable**. Implementation note:
stock `seedcore-lab` cannot serve on Android at the pinned rev (its
Android `main` is empty; `--serve` is desktop-only), so the on-device
binary is `synthexis-cluster-worker/`, a minimal entry over the public
`seedcore_lab::api::serve` surface with a loopback-only bind gate,
built aarch64 and staged in the image as
`/usr/share/stanbeyond/synthexis-cluster/seedcore-lab-android`
(2,541,016 bytes at first build), pushed to the phone as
`seedcore-lab`. Wired only: Wi-Fi clustering
was overruled and stays overruled. There is **no installed app**: the
runner is pushed ephemerally over ADB (zero-install) and started in a
foreground `adb shell`. An APK is a fallback idea only; it is not
built and not part of this design.

```
HP Stream (N4000, 4 GB)                              Android phone (USB cable)
├─ seedcore-lab --serve 127.0.0.1:8765   [local]     └─ seedcore-lab --serve 127.0.0.1:8765  [node]
├─ appliance API 127.0.0.1:7870  ──routes──┐              ▲ device loopback only
│    └─ GUI badge: Standalone / Cluster·N  │              │ adb forward tcp:18765 tcp:8765
└─ node URL http://127.0.0.1:18765 ────────┴──────────────┘  (USB transport only)
```

- On the phone the runner binds **device loopback** `127.0.0.1:8765`.
  It is never bound to the phone's Wi-Fi/LAN interfaces.
- The laptop reaches it through `adb forward tcp:18765 tcp:8765`, so
  the laptop-side node URL is `http://127.0.0.1:18765` — laptop
  loopback, carried over the USB cable by ADB. Nothing is exposed on
  any network interface on either side.
- The appliance API (`127.0.0.1:7870`) is the router: the GUI and API
  clients keep talking to the appliance; the appliance decides per
  request whether the local runner or the node runner answers (§4).

## 2. Why this helps a 4 GB N4000

Grounded in the actual Synthexis API (routes verified in the
Synthexis repo's `src/api.rs`; see §3), not in invented endpoints:

- **Generation-tier escalation runs on phone silicon.** The
  `orion-synthexis` cascade answers pseudo-AI tiers first and
  escalates only genuinely open-ended work to the KeimKern core
  generation tier (`orion_synthexis.tier: "keimkern-core"`,
  `mechanism: "generated"`). That generation is the expensive part on
  a 2-core Goldmont Plus. Routing generation-capable requests to the
  node moves that work to the phone's SoC and leaves the N4000's two
  cores and 4 GB to the OS, GUI, and pseudo tiers. How much faster a
  given phone is, is unmeasured until §9 runs — no number is claimed
  here.
- **Phone library/expert pooling.** A runner reports its seeded-expert
  library in `GET /health` (`expert_count`, `library_bytes`,
  `experts_url`) and lists it at `GET /v1/orion-synthexis/experts`.
  Experts a user has seedified **on the phone** (their own models,
  source license travels with the seed) are therefore visible to the
  cluster through the node's own health/experts surface, without
  copying seeded weights onto the laptop's eMMC or into the image.
  **No seeded weights ship** — not in the image, not in the pushed
  worker payload (§5). An unseeded phone reports `expert_count: 0`
  and still serves the KeimKern core.
- **Pseudo tiers stay local, exact, and fast.** `orion-synthexis-pseudo`
  never generates and stays on the laptop unless the local runner is
  down (§4), so the cluster only wakes for real work; exact symbolic /
  rules / conversational answers don't pay a USB round trip and don't
  depend on the cable.
- **Standalone is unchanged.** No phone, no `adb`, no staged worker,
  unauthorized device — the appliance behaves exactly as the
  standalone Synthexis appliance. Clustering is additive; it can never
  make the base appliance worse or fail its boot.

What clustering is **not**: pooled RAM. The phone is not extra memory
for the laptop, no swap/page pool is written to the phone, and no
single model is split across the two machines. Each runner is whole;
the appliance routes whole requests.

## 3. Runner surface used (actual Synthexis routes)

Only routes that exist in Synthexis `src/api.rs` are used, on both the
local runner (`127.0.0.1:8765`) and the node (same paths via
`127.0.0.1:18765`):

| Route | Use in clustering |
|---|---|
| `GET /health` | Node liveness + identity: `status`, `service: "orion-synthexis-api"`, `checkpoint`, `expert_count`, `library_bytes`, `experts_url`, tier counters |
| `GET /v1/models` | Model list (`orion-synthexis`, `orion-synthexis-pseudo`, `keimkern`, `keimkern-chat/-code/-tool/-text`) |
| `POST /v1/chat/completions` | Chat (OpenAI shape); response carries the `orion_synthexis` tier-attribution block (`tier`, `mechanism`, `confidence`, `expert_wakes`, …) |
| `POST /v1/completions` | Completions shape, routed like chat |
| `GET /v1/orion-synthexis/experts` | Node library listing (header scan; loads no weights) |
| `GET /v1/orion-synthexis/tiers`, `GET /v1/orion-synthexis/tools` | Tier/tool surface, proxied as today |

There is no cluster-specific endpoint on the runner and none is
invented here: a node is indistinguishable from the local runner
except by which loopback port the appliance dialed. Cluster state is
an **appliance** surface: `GET /v1/cluster` on `127.0.0.1:7870` (§6).

## 4. Routing contract

Routing is decided **once, at request start** (snapshot semantics,
§4.3). The model class decides the preferred target:

| Request | Node healthy | Node absent/unhealthy | Local down, node healthy | Both down |
|---|---|---|---|---|
| `orion-synthexis-pseudo` (never generates) | **Local** | Local | Node (fallback) | Honest `503` |
| `orion-synthexis` and other chat/completions models | **Cluster node** | Local | Node | Honest `503` |

### 4.1 Fallback

- If the preferred target fails **before any response bytes** (connect
  refused, forward dead, health-flip mid-flight), the appliance makes
  **exactly one** fallback attempt to the other runner and marks the
  attribution `fallback: true` with a `reason`.
- **No duplicated output, ever.** Once a response has started, there
  is no retry: a mid-response failure is reported as a failure, not
  silently re-answered by the other runner. One request produces at
  most one answer.
- If both runners are down the appliance returns an honest `503`
  naming what was tried. It never fabricates a reply locally.

### 4.2 Attribution

Every chat/completions response carries both blocks, so the GUI can
show *which machine* and *which tier* answered:

- `orion_synthexis` — the answering runner's own tier attribution,
  passed through intact (`tier` / `mechanism` / `confidence` /
  `expert_wakes` / …).
- `cluster` — added by the appliance router:

```json
"cluster": {
  "routed_to": "cluster",
  "node_serial": "<adb serial, or null for mock/standalone>",
  "node_label": "<device model/label, or \"mock\" in mock mode>",
  "fallback": false,
  "reason": "node healthy; generation-capable model prefers cluster"
}
```

`routed_to` is `"cluster"` or `"local"`. `fallback: true` means the
preferred target failed pre-response and the other runner answered;
`reason` says why in plain words. An answer without attribution is a
bug, not a style choice — the same rule the runner already follows
for tiers.

### 4.3 Deferred switch (snapshot at request start)

Node health is polled in the background, but a health change never
reroutes a request already in flight. Each request snapshots the
routing state when it starts and completes (or fails/falls back once,
per §4.1) under that snapshot. The badge (§6) may show `pending`
while a switch is waiting for in-flight work to drain; new requests
use the new state, in-flight requests are never duplicated or moved.

## 5. Node lifecycle

Staging paths on the phone (zero-install, shell-writable, no app):

```
/data/local/tmp/stanbeyond-synthexis/
├── seedcore-lab            (synthexis-cluster-worker, aarch64; see §1)
├── keimkern-scaled.ckpt    (the KeimKern core checkpoint)
└── library/                (user-seedified experts only; ships empty)
```

The pushed payload is the runner binary + core checkpoint + an empty
`library/` directory. **Seeded weights are held back** — none ship in
the image and none are pushed; a user who seedifies their own model
places it in the node's `library/` themselves (source license travels
with the seed).

Lifecycle, driven by the appliance when a device appears:

1. **Detect.** udev tags the ADB USB interface (`ff/42/01`) `uaccess`;
   the appliance polls `adb devices -l`. Only state `device`
   (authorized) is usable; `unauthorized`/`offline` are reported with
   their reason and never treated as ready. Detection can never fail
   the boot.
2. **Push.** `adb push` the worker payload to
   `/data/local/tmp/stanbeyond-synthexis/` (binary, checkpoint,
   `library/`), `chmod +x` the binary. Push is idempotent: re-plugging
   reuses/replaces the same paths.
3. **Forward.** `adb forward tcp:18765 tcp:8765` — laptop loopback
   18765 → device loopback 8765, over USB only.
4. **Start.** Foreground `adb shell` running
   `seedcore-lab --serve 127.0.0.1:8765 --checkpoint
   /data/local/tmp/stanbeyond-synthexis/keimkern-scaled.ckpt
   --library /data/local/tmp/stanbeyond-synthexis/library`.
   Foreground is deliberate: the process's lifetime is tied to the
   cable/session, not daemonized into the phone.
5. **Health.** Poll `GET http://127.0.0.1:18765/health` until
   `status: "ok"` (bounded wait; on timeout the node is reported
   unhealthy with the reason and routing stays local). Read
   `expert_count`/`checkpoint` for the badge and `/v1/cluster`.
6. **Serve.** Node is healthy; routing follows §4. Health keeps
   polling; a flip to unhealthy takes effect for new requests
   (deferred switch, §4.3).
7. **Stop / unplug.** Unplugging kills the foreground `adb shell`, so
   **the worker process dies on unplug**; the forward disappears with
   the device. The appliance marks the node gone, badge returns
   `pending → Standalone`, and in-flight requests finish or fall back
   once per §4.1. Honest leftover note: the pushed files under
   `/data/local/tmp/stanbeyond-synthexis/` **remain on the phone as
   inert files** after unplug — nothing runs them, no app is
   installed, and they can be deleted with
   `adb shell rm -rf /data/local/tmp/stanbeyond-synthexis`. "Ephemeral"
   describes the process and the install footprint, not a promise
   that the bytes vanish.

Safe defaults at every step: no staged Android worker in the image,
no `adb` binary, unauthorized device, push failure, health timeout —
each leaves the appliance **standalone and fully functional**, with
the reason surfaced in the GUI/`/v1/cluster`, never a boot or chat
failure.

## 6. Appliance surface

- `GET /v1/cluster` (`127.0.0.1:7870`) — cluster state: mode
  (standalone/cluster/pending), node serial + label, node URL, node
  health (`expert_count`, `checkpoint` from the node's `/health`),
  local runner health, and the reason for the current state. In mock
  mode (§7) it labels the node `mock`.
- **GUI badge:** `Standalone` (no healthy node), `Cluster · N`
  (N healthy nodes; N is 1 in this design — one wired phone),
  `pending` (device seen / node starting / switch draining per
  §4.3). The badge must never claim cluster routing that isn't
  happening: `Cluster · 1` only after node `/health` is `ok`.
- Chat/completions responses carry the `cluster` attribution block
  (§4.2) alongside `orion_synthexis`.

## 7. Mock mode (host testing, never a device claim)

For reproducible host testing without a phone, the appliance accepts:

```sh
STANBEYOND_CLUSTER_NODE_URL=http://127.0.0.1:18765
```

- **Loopback only**, validated the same way as the local runner URL:
  a LAN/public URL is refused, not dialed.
- The node at that URL is labelled **`mock`** in `/v1/cluster`, the
  badge, and attribution (`node_label: "mock"`, `node_serial: null`).
  A mock node is a second `seedcore-lab` on the same host; it proves
  routing/fallback/attribution logic and **nothing** about a real
  phone, USB, or ADB.
- [`../smoke/cluster-mock-peer.sh`](../smoke/cluster-mock-peer.sh) is
  the harness: local runner on 8765, mock node runner on 18765,
  appliance API on 7870 with the env above; asserts standalone
  baseline, cluster routing with tier attribution, pseudo-stays-local,
  node-killed fallback (`fallback: true`), and both-down honest 503,
  with real curl output per assertion.

## 8. Security

- **Loopback + USB only.** Local runner `127.0.0.1:8765`, appliance
  `127.0.0.1:7870`, node URL `http://127.0.0.1:18765` via
  `adb forward`, node bind device-loopback `127.0.0.1:8765`. No LAN
  bind, no tunnel, no reverse proxy, no Wi-Fi path — on either
  machine. Loopback has no auth by design; that is only safe because
  nothing here leaves the cable.
- **Authorization is the phone's.** ADB requires USB debugging enabled
  and the user accepting "Allow USB debugging" for this laptop's key;
  an `unauthorized` device gets nothing pushed and nothing forwarded.
- **No installed app, no persistence hooks.** The worker is a
  foreground shell process in `/data/local/tmp`; it does not survive
  unplug/reboot, installs no package, and requests no Android
  permissions. Inert leftover files are stated honestly in §5.7.
- **No seeded weights move.** The push payload is binary + core
  checkpoint + empty library. User-seedified experts stay where the
  user put them; the cluster reads the node's `expert_count`/listing,
  it does not copy libraries between machines.
- USB block storage rules are unchanged: no swap/page pool on USB
  storage, read-only mounts, never eligible for the safe SD format
  (removable MMC only).

## 9. On-laptop / phone test steps (Stanley, real hardware)

Not yet run — no real phone was available when this was written.
Report could-not-check rather than assuming any step.

Setup:

1. Phone: enable Developer options → **USB debugging on**. Use a
   **data cable** (charge-only cables will not enumerate ADB).
2. Boot the kiosk image on the HP Stream. Badge should read
   **Standalone**; chat works against the local runner.
3. Plug the phone in. On the phone, accept **"Allow USB debugging"**
   (check "Always allow from this computer" only if you want to skip
   it next time).
4. On the laptop, `adb devices -l` must show the phone with state
   **`device`** — not `unauthorized` (prompt not accepted / wrong
   cable / debugging off) and not `offline` (replug). Only `device`
   proceeds.

Expectations:

5. Badge: `Standalone` → `pending` (push + start + health; expect
   seconds to ~a minute on first plug, faster on re-plug when the
   payload is already on the phone) → **`Cluster · 1`** once node
   `/health` answers `ok`. If it sticks at `pending`, `GET
   /v1/cluster` must say why (push failed, health timeout, …) and
   chat must keep working locally.
6. Ask an open-ended question (generation-capable model): answer
   attribution shows `cluster.routed_to: "cluster"` with the phone's
   serial/label, plus the `orion_synthexis` tier block.
7. Ask a pseudo question (e.g. "15% of 200" on
   `orion-synthexis-pseudo`): `routed_to: "local"`, exact answer,
   no dependence on the cable.
8. **Unplug mid-generation:** start a long generation routed to the
   node, pull the cable. Expect exactly one outcome — the in-flight
   answer completes, or one local fallback answer with
   `fallback: true` — **never two answers, never a duplicated or
   spliced reply**. Badge goes `pending` → `Standalone`; subsequent
   questions route local.
9. After unplug, confirm the worker is gone: replug and
   `adb shell ps -A | grep seedcore-lab` shows no surviving process
   from the previous session (a fresh one may start for the new
   session). Leftover files under
   `/data/local/tmp/stanbeyond-synthexis/` are expected and inert.
10. Safe defaults: boot with no phone (Standalone, all chat local);
    plug in with USB debugging **off** or decline the prompt
    (`unauthorized`: badge stays Standalone, reason surfaced, nothing
    pushed); image without a staged Android worker or without `adb`
    (Standalone, reason surfaced). None of these may fail boot or
    chat.

## 10. What is NOT claimed

- No real-device proof: no phone has run the pushed worker, no USB
  timing/speed/capacity number exists, and the mock harness (§7)
  proves routing logic only.
- No N4000 boot or speed claim follows from this document (unchanged
  repo rule: only booting/measuring on the laptop establishes those).
- No pooled RAM, no model splitting, no phone-as-swap.
- No Wi-Fi/LAN clustering, ever (overruled); no installed Android app
  (APK fallback only, not built).
- No seeded weights shipped or pushed; expert pooling covers only
  experts the user seedified themselves.
- Multi-node (>1 phone) routing is out of scope; the badge's `N` is
  honest headroom, not a shipped capability.
