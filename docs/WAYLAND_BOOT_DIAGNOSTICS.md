# Wayland kiosk boot diagnostics (HP Stream, N4000)

This is the on-laptop checklist for the Wayland kiosk image
(`stanbeyond-appliance-wayland-kiosk-amd64.hybrid.iso`). It is for the
situation in the first real-hardware boot: the boot log reaches
`graphical.target`, `greetd.service` starts, and then the screen stays on
the boot log with no GUI and no login prompt.

The ACPI BIOS errors at the top of the boot log (`CreateField of length
zero`, `_SB.WMID.WQBC` abort, `hp_bioscfg` error `0x3`) are HP firmware
noise: boot continued past them, so do not treat them as the cause unless
the checks below point at them. The last-line ACPI warning about a time
parameter is the same kind of noise.

## What to do first

1. Wait at least 60 seconds after `Reached target graphical.target`. The
   first boot is slow; the GUI can take a while to appear.
2. If the screen is still on the boot log, switch to a text console:
   press **Ctrl+Alt+F2** (Cage allows VT switching with `-s`, so this
   should work; if F2 does nothing, try **Ctrl+Alt+F3**).
3. Log in as `appliance`. The live image default password is `live`.
   (There is no `sudo` in the live session; these commands all run as the
   unprivileged `appliance` user.)

## Read the kiosk log first

```sh
cat ~/stanbeyond-kiosk.log
```

The launcher writes one line per boot attempt here: the user and groups
it started with, the `XDG_RUNTIME_DIR` it used, the logind sessions it
saw, the DRM devices in `/dev/dri`, and either `launching Cage` or an
`ERROR:` line saying what was missing (`/dev/dri/card0` or the GUI
binary). If this file does not exist, the launcher never ran — go to the
greetd checks below.

## Then check the services

```sh
systemctl status greetd.service
journalctl -b -u greetd.service --no-pager | tail -n 100
systemctl status systemd-logind.service seatd.service
loginctl list-sessions
loginctl show-session "$(loginctl --no-legend list-sessions | awk '$3 == "appliance" { print $1; exit }')"
id appliance
ls -l /dev/dri /dev/input
dmesg | grep -i -E 'i915|drm|firmware' | tail -n 50
```

What each answer means:

- `greetd.service` is `failed` and the journal shows it hit its start
  limit (`Start request repeated too quickly`) — the session is exiting
  immediately. Read the kiosk log and the journal lines just before the
  failures for the Cage/GUI error.
- `loginctl list-sessions` shows no session for `appliance`, or the
  session is not `active` — the logind session was never registered.
  Check `journalctl -b -u systemd-logind.service` and whether
  `greetd.service` started before logind finished.
- `id appliance` does not list `render` and `input` — the boot entry did
  not carry the `live-config.user-default-groups` fix. Check
  `cat /proc/cmdline`.
- `/dev/dri` is missing or has no `card0` — the i915 driver did not
  load or did not find the display. Check `dmesg | grep -i i915` for
  firmware errors and `lsmod | grep i915`.
- `seatd.service` is running but Cage still fails to open a seat —
  check `journalctl -b -u seatd.service` and whether logind also owns
  the seat (`loginctl seat-status seat0`).

## If the kiosk session exits

greetd falls back to its text greeter on tty1: a plain shell prompt
running as the `_greetd` user (`agreety --cmd /bin/sh`). That is the
designed fallback, not a second failure. From that shell you can read
the same kiosk log at `/home/appliance/stanbeyond-kiosk.log` and run
the checks above. To get back to the GUI from there, restart greetd
(`systemctl restart greetd.service` needs root; on the live image use
the tty2 `appliance` login and `systemctl --user` will not help — the
cleanest path is to reboot and watch the log again).

## Capturing logs to share

From the tty2 login, copy the useful logs onto a USB stick (or
photograph the screen if no stick is handy):

```sh
journalctl -b --no-pager > /tmp/boot.log
journalctl -b -u greetd.service --no-pager > /tmp/greetd.log
cp ~/stanbeyond-kiosk.log /tmp/kiosk.log
dmesg > /tmp/dmesg.log
```

The three files that matter most, in order, are `kiosk.log`,
`greetd.log`, and the `i915`/`drm` lines of `dmesg.log`.

## What was already fixed (2026-12-04)

- The fallback greeter user was `greeter`, which does not exist on
  Debian — greetd creates `_greetd`. Fixed to `_greetd`, so the
  fallback shell now actually starts when the kiosk session exits.
- greetd could start before logind/D-Bus were ready, so the session
  could launch with no registered logind seat for Cage/libseat. The
  greetd override now orders after `systemd-logind.service` and
  `dbus.service`, and resets the upstream tty7 ordering to tty1.
- The live user was not in the `render` or `input` groups (live-config
  defaults), so Cage could not open `/dev/dri/renderD128` or
  `/dev/input/*` without a logind seat handing it file descriptors.
  The kiosk build now adds both groups on the kernel command line.
- `seatd` (seat fallback), `libpam-systemd` (logind session +
  `XDG_RUNTIME_DIR` creation) and `libwayland-egl1` (GUI EGL path) are
  now explicit packages in the kiosk image instead of being left to
  transitive dependencies.
- The launcher now guarantees `XDG_RUNTIME_DIR` exists, checks for
  `/dev/dri/card0` and the GUI binary before starting Cage, and logs
  every attempt to `~/stanbeyond-kiosk.log` and the journal.

None of this is a claim that the image boots on the N4000: that is only
established by booting the rebuilt image on the laptop and seeing the
GUI, using the steps above if it still hangs.

## Runner health (Synthexis, 127.0.0.1:8765)

Once the GUI is up — or from the tty2 `appliance` login if chat looks
dead while the GUI works — check the AI runner separately from the
session. The runner is Synthexis `seedcore-lab`, loopback only:

```sh
curl -s http://127.0.0.1:8765/health
curl -s http://127.0.0.1:8765/v1/models
curl -s -X POST http://127.0.0.1:8765/v1/chat/completions \
  -H 'Content-Type: application/json' \
  -d '{"model":"orion-synthexis","messages":[{"role":"user","content":"15% of 200"}]}'
```

What each answer means:

- `/health` answers with status/checkpoint — runner is up; a chat
  reply should carry tier attribution (which pseudo-AI tier answered,
  or escalation to the KeimKern core).
- Connection refused — the runner process is not running or crashed;
  the GUI must surface this, not answer locally. Check the runner
  unit's journal (`journalctl -b --no-pager | grep -i seedcore`) and
  whether `keimkern-scaled.ckpt` is present where the unit expects it.
- `/health` answers but chat hangs — capture the exact request and
  the runner journal lines; do not expose the port to debug it. The
  bind stays `127.0.0.1` only, always.
