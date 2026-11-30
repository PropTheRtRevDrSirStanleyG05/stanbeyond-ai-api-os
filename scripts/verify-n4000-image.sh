#!/usr/bin/env bash
set -euo pipefail

if [[ $# -ne 1 || ! -f "$1" ]]; then
    echo "Usage: $0 PATH_TO_N4000_HYBRID_ISO" >&2
    exit 2
fi
iso="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"
repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

bash "$repo_root/scripts/verify-live-image.sh" "$iso"

tmpdir="$(mktemp -d)"
trap 'rm -rf "$tmpdir"' EXIT
xorriso -osirrox on -indev "$iso" -extract /live/filesystem.squashfs "$tmpdir/filesystem.squashfs" >/dev/null
unsquashfs -ll "$tmpdir/filesystem.squashfs" >"$tmpdir/rootfs-list.txt"
unsquashfs -cat "$tmpdir/filesystem.squashfs" var/lib/dpkg/status >"$tmpdir/dpkg-status"

python3 - "$tmpdir/dpkg-status" <<'PY'
import sys
from pathlib import Path

status_path = Path(sys.argv[1])
paragraphs = status_path.read_text(errors="replace").split("\n\n")
packages = {}
for paragraph in paragraphs:
    fields = {}
    for line in paragraph.splitlines():
        if line and not line[0].isspace() and ": " in line:
            key, value = line.split(": ", 1)
            fields[key] = value
    if fields.get("Package"):
        packages[fields["Package"]] = fields

removed = [
    "amd64-microcode",
    "dahdi-firmware-nonfree",
    "firmware-amd-graphics",
    "firmware-ast",
    "firmware-bnx2",
    "firmware-bnx2x",
    "firmware-cavium",
    "firmware-ivtv",
    "firmware-linux",
    "firmware-linux-nonfree",
    "firmware-marvell-prestera",
    "firmware-myricom",
    "firmware-netronome",
    "firmware-netxen",
    "firmware-nvidia-graphics",
    "firmware-nvidia-tesla-535-gsp",
    "firmware-qlogic",
    "firmware-siano",
]
retained = [
    "intel-microcode",
    "firmware-intel-graphics",
    "firmware-intel-misc",
    "firmware-intel-sound",
    "firmware-iwlwifi",
    "firmware-ath9k-htc",
    "firmware-atheros",
    "firmware-brcm80211",
    "firmware-carl9170",
    "firmware-ipw2x00",
    "firmware-libertas",
    "firmware-mediatek",
    "firmware-realtek",
    "firmware-sof-signed",
    "firmware-zd1211",
    "bluez-firmware",
    "atmel-firmware",
    "firmware-cirrus",
    "firmware-linux-free",
    "firmware-misc-nonfree",
]

def installed(name):
    return packages.get(name, {}).get("Status") == "install ok installed"

missing = [name for name in retained if not installed(name)]
still_installed = [name for name in removed if installed(name)]
if missing:
    print("Expected retained Intel/Wi-Fi/audio packages are missing: " + ", ".join(missing), file=sys.stderr)
    raise SystemExit(1)
if still_installed:
    print("Packages selected for removal remain installed: " + ", ".join(still_installed), file=sys.stderr)
    raise SystemExit(1)
print(f"Firmware package policy verified: {len(removed)} removed; {len(retained)} Intel/Wi-Fi/audio packages retained.")
PY

# Check actual firmware paths, including selected files from mixed packages.
banned_regex='usr/lib/firmware/(amd/|amd-ucode/|amdgpu/|amdnpu/|nvidia/|ast_dp501_fw\.bin$|bnx2/|bnx2x/|cavium/|liquidio/|mrvl/prestera/|myri10ge_|netronome/|netxen/|phanfw\.bin$|qed/|qlogic/|cbfw-|ct2fw-|ctfw-|ql[0-9]{4}_|3com/|cxgb3/|cxgb4/|kaweth/|microchip/|tehuti/|tigon/|as102_data|av7110/|dabusb/|dvb-|dvb_nova|cmmb_|isdbt_|sms1xxx|tdmb_|go7007/|mts_(cdma|edge|gsm)\.fw$|s2250|v4l-cx|v4l-pvrusb2-|dahdi-fw)|usr/share/dahdi/|var/lib/dahdi/'
if grep -E "$banned_regex" "$tmpdir/rootfs-list.txt"; then
    echo "N4000-excluded firmware payloads remain in the embedded filesystem." >&2
    exit 1
fi

for expected in \
    'usr/lib/firmware/i915/' \
    'usr/lib/firmware/intel/sof/' \
    'usr/lib/firmware/iwlwifi-' \
    'usr/lib/firmware/ath' \
    'usr/lib/firmware/rtl'; do
    if ! grep -Fq "$expected" "$tmpdir/rootfs-list.txt"; then
        echo "Expected Intel/Wi-Fi/audio firmware path is missing: $expected" >&2
        exit 1
    fi
done

printf 'N4000 firmware verification passed: AMD/NVIDIA, targeted server/network, tuner, and telephony assets are absent; Intel, Wi-Fi, and audio support remains.\n'
printf 'This is static image verification only; the N4000 laptop was not tested.\n'
