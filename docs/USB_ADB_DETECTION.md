# USB-ADB detection — SUPERSEDED by USB clustering

**Superseded 2026-12-13.** This document described a detection-only
scope: the OS noticed an attached Android device and did nothing with
it. Stanley's direction ("Keep working on USB clustering") replaced
that scope. The current design is
[`USB_CLUSTERING.md`](USB_CLUSTERING.md): a wired Android phone becomes
a full Synthexis runner node via ADB zero-install ephemeral push
(`/data/local/tmp/stanbeyond-synthexis/`), `adb forward tcp:18765`,
device loopback `127.0.0.1:8765`, with appliance-side routing,
one-shot fallback, cluster attribution, and a
Standalone/Cluster·N/pending badge.

Detection still exists — as step 1 of the node lifecycle in
`USB_CLUSTERING.md` §5 (udev `ff/42/01` `uaccess` tag,
`adb devices -l`, only state `device` usable, detection never fails
boot) — but "detection only / no offload / nothing is pushed" is no
longer the architecture and must not be quoted as current. This file
is kept only so old links land on the pointer above.
