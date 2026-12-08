#!/usr/bin/env bash
# Prints one line whenever disk space needs attention; silent otherwise.
#   C: free below RSURE_MIN_HOST_GB (default 20), or
#   the Podman VM's root filesystem above RSURE_MAX_VM_PCT used (default 60).
# Checks every RSURE_DISK_INTERVAL seconds (default 300).
set -u
min_host="${RSURE_MIN_HOST_GB:-20}"
max_vm="${RSURE_MAX_VM_PCT:-60}"
interval="${RSURE_DISK_INTERVAL:-300}"
while true; do
  host=$(powershell -NoProfile -c '[int]((Get-PSDrive C).Free/1GB)' 2>/dev/null | tr -d '\r')
  vm=$(MSYS_NO_PATHCONV=1 wsl -d podman-machine-default -- df --output=pcent / 2>/dev/null | tail -1 | tr -dc '0-9')
  if [[ -n "$host" && "$host" -lt "$min_host" ]]; then echo "LOW HOST DISK: C: ${host} GB free (VM ${vm:-?}% used)"; fi
  if [[ -n "$vm" && "$vm" -gt "$max_vm" ]]; then echo "VM DISK HIGH: ${vm}% used (C: ${host:-?} GB free)"; fi
  if [[ -z "$host" || -z "$vm" ]]; then echo "DISK CHECK FAILED: host='${host}' vm='${vm}'"; fi
  sleep "$interval"
done
