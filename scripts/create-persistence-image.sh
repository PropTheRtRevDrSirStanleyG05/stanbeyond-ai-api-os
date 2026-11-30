#!/usr/bin/env bash
set -euo pipefail

usage() {
    echo "Usage: $0 IMAGE_PATH [SIZE_MIB]" >&2
    echo "Creates a new sparse ext4 image labeled STANBEYOND_DATA with /home/appliance persistence." >&2
}

if [[ $# -lt 1 || $# -gt 2 ]]; then
    usage
    exit 2
fi

image=$1
size_mib=${2:-2048}
if [[ ! "$size_mib" =~ ^[0-9]+$ ]] || (( size_mib < 128 )); then
    echo "SIZE_MIB must be an integer of at least 128." >&2
    exit 2
fi
if [[ -e "$image" || -L "$image" ]]; then
    echo "Refusing to overwrite an existing path: $image" >&2
    exit 2
fi

for tool in truncate mkfs.ext4 debugfs e2label; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "Missing required command: $tool" >&2
        exit 2
    fi
done

umask 077
conf_file="$(mktemp /tmp/stanbeyond-persistence.conf.XXXXXX)"
created_image=0
cleanup() {
    rm -f "$conf_file"
    if [[ "$created_image" -eq 1 ]]; then
        rm -f -- "$image"
    fi
}
trap cleanup EXIT
printf '%s\n' '/home/appliance' > "$conf_file"

truncate -s "${size_mib}M" "$image"
created_image=1
mkfs.ext4 -q -F -L STANBEYOND_DATA "$image"
debugfs -w -R "write $conf_file /persistence.conf" "$image" >/dev/null 2>&1

if [[ "$(e2label "$image")" != "STANBEYOND_DATA" ]]; then
    echo "The created filesystem does not have the expected label." >&2
    exit 1
fi

created_image=0
printf 'Created %s (%s MiB), ext4 label STANBEYOND_DATA, persistence.conf: /home/appliance\n' "$image" "$size_mib"
printf 'For a QEMU test, attach it as a second disk alongside the ISO; do not write it to a physical device.\n'
