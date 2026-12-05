# USB clustering (wired ADB / USB network)

Final clustering decision (Chat 2, Dec 3): wired clustering for
Android/ChromeOS devices over ADB, ending on an **ephemeral push** —
a small static Rust worker is pushed to `/data/local/tmp/ai_worker`,
runs in the foreground of an `adb shell` session, and dies with that
session when the cable is unplugged. **No installed app.** A
companion APK is a fallback only (see below) and is **not built**.

Earlier Wi-Fi / generic RPC clustering was overruled and is not
implemented. Do not build it. This is the same Debian Wayland kiosk
appliance, not a separate pure-Rust/KMS OS.

## What this stream delivers

* **Discovery** (`src/cluster.rs`): USB network interfaces
  (`usb*` / `enx*` under `/sys/class/net`) and ADB devices
  (`adb devices -l`). Runs in a background supervisor thread in
  the GUI, every 5 s, plus immediately when a udev-triggered
  helper touches `/run/stanbeyond/cluster-rescan`.
* **Ephemeral push**: for an authorized ADB device, the host pushes
  the worker binary, `chmod 755`s it, forwards `tcp:18080`, and
  starts it in the foreground of `adb shell`. The worker dies when
  the shell ends (unplug → SIGHUP / stdin EOF), and the supervisor
  kills the shell and best-effort removes the pushed binary when the
  device disappears.
* **Auto standalone/cluster switching** with a GUI badge and node
  list: Cluster mode when at least one worker is answering pings;
  Standalone otherwise. A switch is **never applied while a
  generation runs** — it is stored as pending, shown in the badge
  ("Cluster · 1 node → Standalone pending"), and applied when the
  generation finishes or the user stops it. A plug/unplug event
  never kills a running generation.
* **API**: `GET /v1/cluster` (live snapshot) and a `cluster` block
  in `GET /v1/capabilities` (cheap observations only: sysfs
  interfaces + whether adb/worker are installed, no subprocess).
* **udev + systemd** (Wayland kiosk variant only): an ADB-interface
  rule (`bInterfaceClass ff / bInterfaceSubClass 42 /
  bInterfaceProtocol 01`, `TAG+="uaccess"` so the kiosk user can
  open the device, no group change), a USB-net rule, and two
  oneshot units that only bring the link up / touch the rescan
  flag. The helper always exits 0; nothing here can fail the boot.
* **Worker** (`worker/src/main.rs`): std-only, loopback TCP
  `127.0.0.1:18080`, newline JSON, protocol v1:
  `ping` / `info` (model, cores, RAM) / `shutdown`. Nothing else.

## What it does NOT do (honest scope)

* **No inference offload.** Generation still runs locally (llama.cpp
  CPU) in both modes. The worker protocol is ping/info/shutdown
  only. Distributed inference is a later step, gated on a real-device
  test of this stream — do not claim a cluster speedup.
* **No N4000 speed/token claim** anywhere in this stream.
* **No APK.** The companion APK is fallback-only: it is documented
  here, not built, and is only to be built if the push path is done
  and green and the push path turns out unusable on a real device.
  If that day comes, the APK would be a minimal shell that starts
  the same worker binary on launch and stops it on exit; nothing
  about the host side changes.
* **No Wi-Fi clustering.** Overruled; do not add it.

## Files

| File | Role |
|---|---|
| `src/cluster.rs` | Discovery, ADB command builders, state machine, supervisor, snapshot JSON, unit tests |
| `worker/src/main.rs` | Ephemeral worker binary + protocol tests |
| `src/api.rs` | `GET /v1/cluster`, `cluster` block in capabilities |
| `src/gui.rs` | Badge, USB-cluster section, supervisor thread, deferred-switch wiring |
| `variants/wayland-kiosk/files/etc/udev/rules.d/99-stanbeyond-cluster.rules` | ADB + USB-net triggers |
| `variants/wayland-kiosk/files/etc/systemd/system/stanbeyond-cluster-link@.service` | Link-up on USB-net add/remove |
| `variants/wayland-kiosk/files/etc/systemd/system/stanbeyond-cluster-scan.service` | Rescan poke on ADB add/remove |
| `variants/wayland-kiosk/files/usr/local/bin/stanbeyond-cluster-net` | Link/rescan helper (always exits 0) |
| `scripts/build-ai-worker-android.sh` | Cross-build the worker, stage `local/ai_worker` |
| `scripts/stage-ai-worker.sh` | Stage the worker into an image (auto-builds it if missing, validates aarch64 ELF, fails the build rather than shipping without it) |
| `scripts/build-wayland-kiosk-image.sh` | Installs the rules/units/helper; stages the worker via `stage-ai-worker.sh` |
| `scripts/build-live-image.sh` | Same worker staging, for the base live image and the N4000 derivative |
| `variants/wayland-kiosk/appliance.list.chroot` | Adds `android-sdk-platform-tools` (adb) |

## Worker binary lookup (host side)

In order: `$STANBEYOND_AI_WORKER`, `/usr/share/stanbeyond/ai_worker`
(image install location), `~/.local/share/stanbeyond/ai_worker`,
`/mnt/usb_models/ai_worker` (a worker staged on a mounted USB
model drive). If none exists, devices are still detected and shown,
but the node state is "worker not installed" and nothing is pushed.

Build it on a machine with the Android target + NDK:

```sh
scripts/build-ai-worker-android.sh   # cargo ndk, stages local/ai_worker
```

The script fails cleanly when `cargo-ndk`, the
`aarch64-linux-android` target, or the NDK is missing. The image
build stages the binary through `scripts/stage-ai-worker.sh`
(`scripts/build-wayland-kiosk-image.sh` and
`scripts/build-live-image.sh`, which the N4000 derivative uses):
if `local/ai_worker` is missing it is built on demand; if the
build fails, the image build FAILS LOUDLY with instructions
instead of shipping an image without it. The only way to ship
without the worker is the explicit opt-out
`STANBEYOND_SKIP_AI_WORKER=1`, which prints a loud warning. The
staged binary is checked to be an ARM aarch64 ELF before it is
installed, and the image verifiers (`verify-live-image.sh`,
`verify-wayland-kiosk-image.sh`, and via the former,
`verify-n4000-image.sh`) require
`usr/share/stanbeyond/ai_worker` in the image and check it is a
stripped aarch64 ELF. The binary itself is never committed to git
(`local/` is gitignored). Reference build (2026-12-05, NDK
26.3.11579264, cargo-ndk, `aarch64-linux-android` target — all
already present on this host, nothing installed): stripped aarch64
ELF, 429,120 bytes, sha256
`1b067ce6dd3d1e2818756387f51225480ee386d9ece812eaf8c26fdcc72c07e9`;
the host-side worker crate's 6 protocol tests pass, and the full
`cargo test` suite stays green.

## How the pieces talk

```
phone --USB--> udev rule (ADB iface / usb*|enx* net)
                  |  (oneshot, always exit 0)
                  v
         stanbeyond-cluster-net link|rescan
                  |  touches /run/stanbeyond/cluster-rescan
                  v
         GUI supervisor thread (5 s poll + rescan flag)
                  |  adb devices -l, sysfs scan
                  |  push / chmod / forward / adb shell ai_worker
                  |  ping 127.0.0.1:18080
                  v
         state machine -> badge / node list / GET /v1/cluster
```

The GUI and the API are separate processes: the API runs its own
read-only observation (`cluster::observe()`, no push, no state
machine) per `GET /v1/cluster` request. The GUI owns the only
state machine and the only push path.

## On-laptop test steps (Stanley)

Prerequisites on the laptop image: `android-sdk-platform-tools`
installed (in the image package list) and the worker binary staged
(`/usr/share/stanbeyond/ai_worker` — check the GUI's USB-cluster
section says "Worker binary: installed at …"; if it says "not
installed", stage it first, see above).

### 1. Standalone baseline (nothing plugged in)

1. Boot the kiosk image, open the AI Appliance Console.
2. Header badge (top right) reads **● Standalone** (grey).
3. The "USB cluster" section reads "Standalone: no cluster node
   attached." and "adb: installed", "Worker binary: installed at
   /usr/share/stanbeyond/ai_worker".
4. `curl http://127.0.0.1:7870/v1/cluster` (from a terminal on the
   laptop, if the API is running) returns `"mode": "Standalone"`,
   `"node_count": 0`.

### 2. Plug in a phone (ADB path)

1. On the phone: Settings → About phone → tap Build number 7×
   (Developer options on), then Developer options → **USB
   debugging ON**. Use a data cable (charge-only cables do not
   work), plug it into the laptop.
2. On the phone, accept the "Allow USB debugging?" prompt for this
   laptop (check "Always allow from this computer" if you want).
3. Within ~5 s the badge should read **● Cluster · 1 node**
   (green). The USB-cluster section lists the phone (model name),
   state "worker running", and the worker's reported cores/RAM.
4. `adb devices` on the laptop should list the phone as `device`
   (not `unauthorized` — if unauthorized, the prompt in step 2 was
   not accepted; the GUI shows "not usable (state: unauthorized)").
5. On the phone, `adb shell ls -l /data/local/tmp/ai_worker`
   should show the pushed binary while plugged in.

### 3. Safe switching while generating

1. Start a generation in the GUI (any local model).
2. While it runs, unplug the phone. The badge must show
   **"Cluster · 1 node → Standalone pending"** (amber) and the
   section must say the switch is waiting for the generation to
   finish. **The generation must keep running and finish normally.**
3. When it finishes, the badge flips to **● Standalone** on its own.
4. Plug the phone back in mid-generation: badge shows
   "Standalone → Cluster pending" until the generation ends, then
   flips to Cluster.

### 4. Unplug cleanup

1. With no generation running, unplug the phone. Badge returns to
   Standalone within ~5 s.
2. Plug the phone back in and run `adb shell ls
   /data/local/tmp/ai_worker` — after an unplug the supervisor
   attempts removal, so the file should be gone until the next
   plug-in pushes it again. (If the cable is yanked mid-push the
   file may remain; the next plug-in overwrites it — harmless,
   `/data/local/tmp` is cleared on phone reboot.)

### 5. No-worker / no-adb behaviour (safe defaults)

1. If the worker binary is missing, plugging a phone in shows the
   node as "worker not installed" and the badge stays Standalone.
   Nothing is pushed, nothing crashes.
2. If `adb` is missing, the section says "adb: not installed" and
   discovery reports no ADB devices; the appliance works standalone.

## What could NOT be verified without real devices

* No Pixel phone, Chromebook, or Android device was available in
  this VM, and no `adb` binary was installed here — so **no real
  push, no real worker run on a device, no real plug/unplug
  transition was observed**. The state machine, parsing, command
  construction, and protocol are unit-tested; the end-to-end path
  is not.
* The udev rules and systemd units were syntax-checked
  (`udevadm verify`, `systemd-analyze verify`) but never triggered
  by a real device event.
* The worker **does** cross-compile for `aarch64-linux-android`
  (verified here with `cargo ndk`), and its host build passes its
  protocol tests — but it has never run on Android hardware.
* The kiosk image itself was not rebuilt here (no live-build /
  Debian host in this VM), so the install lines in
  `scripts/build-wayland-kiosk-image.sh` and the
  `android-sdk-platform-tools` package entry are unproven until an
  image build runs on a Debian host. The staging helper itself
  (`scripts/stage-ai-worker.sh`) was exercised here in all four
  paths — staged binary, on-demand auto-build (reproducible,
  identical sha256), explicit skip opt-out, build failure, and
  wrong-arch rejection — but the end-to-end image build that calls
  it is not.
* ChromeOS devices speak ADB the same way, but none was tested;
  treat ChromeOS as "same code path, unverified device".

## Troubleshooting

* Badge stays Standalone with the phone plugged in: check the node
  line in the USB-cluster section — it names the reason
  ("unauthorized", "worker not installed", "push failed: …").
* `unauthorized`: accept the USB-debugging prompt on the phone;
  if it never appears, toggle USB debugging off/on, try another
  cable/port, and check `adb devices` shows the serial.
* Push fails with "no permissions": the udev rule grants the seat
  user access via `uaccess`; if the rule did not apply (old image),
  re-plug after `sudo udevadm control --reload-rules`.
* Worker answers nothing: `adb forward --list` should show the
  phone's serial with `tcp:18080`; `adb shell ps -A | grep
  ai_worker` should show the process while plugged in.
