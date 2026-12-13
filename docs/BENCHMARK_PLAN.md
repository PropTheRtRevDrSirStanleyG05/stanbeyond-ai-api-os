# N4000 validation plan — measuring the Synthexis runner on hardware

Do not infer target performance from host or QEMU results. Host
receipts ([`SYNTHEXIS_RUNNER_SMOKE.md`](SYNTHEXIS_RUNNER_SMOKE.md))
prove the runner builds AVX-free and answers with tier attribution;
they say nothing about N4000 speed. Public reference points are
context only ([`PUBLIC_BENCHMARKS.md`](PUBLIC_BENCHMARKS.md)): no
cited public result establishes N4000 LLM tokens/s.

## Capture first

Exact board, firmware, RAM/channel configuration, storage devices,
cooling state, kernel, Mesa stack, power source (AC/battery), and
image SHA-256. Record `/proc/cpuinfo` flags — expect SSE4.2/AES/SHA,
**no AVX** (Goldmont Plus ceiling).

## Measurements (on the laptop, runner on 127.0.0.1:8765)

Cold run + warm repeat for each; keep checkpoint
(`keimkern-scaled.ckpt`), prompts, and power state constant.

1. Boot: time to GUI, time to `GET /health` answering; kiosk log
   clean ([`WAYLAND_BOOT_DIAGNOSTICS.md`](WAYLAND_BOOT_DIAGNOSTICS.md)).
2. Pseudo-AI tier latency: symbolic query (e.g. `15% of 200`) and a
   conversational turn via `POST /v1/chat/completions`, model
   `orion-synthexis`; record the tier attribution fields verbatim.
3. Escalation: an open-ended prompt that reaches the KeimKern core;
   record tokens/s from the response usage/attribution, separately
   from pseudo-tier latency — never blend into one speed claim.
4. Memory: runner RSS at idle and during generation, GUI RSS, ZRAM
   usage, swap-tier activity (`swapon --show`, `/proc/meminfo`)
   against the shared 4 GB.
5. Thermals/clocks: CPU frequency + temperature and UHD 600
   frequency during a sustained generation; note any throttling.
   Tuning is best-effort and unmeasured until this runs.
6. Storage: microSD raw-block swap behavior under memory pressure
   (only with a dedicated card prepared via the safe format);
   persistence-volume behavior if used.
7. USB clustering: plug in an Android device (USB debugging on, data
   cable, accept "Allow USB debugging"); badge Standalone → pending →
   Cluster·1, generation-capable chat attributed `routed_to:
   "cluster"`, pseudo stays local, unplug mid-generation yields one
   answer (complete or one `fallback: true`), badge back to
   Standalone, worker process gone. Checklist:
   [`USB_CLUSTERING.md`](USB_CLUSTERING.md) §9. Mock-peer routing
   receipts (`smoke/cluster-mock-peer.sh`) are host logic proof, not
   device numbers.

## Safety and reporting

- No power/clock limit forcing as a default step; RAPL stays opt-in.
- No writes to internal storage without an explicit approved plan;
  the SD format destroys card data by design — dedicated card only.
- Report measured numbers with exact settings; label estimates as
  estimates. A result that could not be checked is reported as
  could-not-check, never silently dropped or assumed.
