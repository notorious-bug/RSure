#!/usr/bin/env bash
# Frees disk used by RSure builds. Safe to run while agents work:
#   - removes stopped containers and dangling images (never tagged ones);
#   - removes rsure-target-* volumes whose worktree no longer exists and that no container uses
#     (keeps rsure-target-RSure, the main checkout's cache);
#   - trims the VM filesystem so freed blocks can be reclaimed.
# Pass --dry-run to only list what would be removed.
set -u
dry=""; [[ "${1:-}" == "--dry-run" ]] && dry=1
run() { if [[ -n "$dry" ]]; then echo "would: $*"; else "$@"; fi; }

run podman container prune -f >/dev/null
run podman image prune -f >/dev/null

in_use=$(podman ps -a --format '{{.Mounts}}')
existing=$(MSYS_NO_PATHCONV=1 wsl -d podman-machine-default -- ls /home/user/wt 2>/dev/null | tr -d '\r')
for vol in $(podman volume ls --format '{{.Name}}' | grep '^rsure-target-'); do
  name="${vol#rsure-target-}"
  [[ "$name" == "RSure" ]] && continue
  grep -qx "$name" <<<"$existing" && continue
  grep -q "$vol" <<<"$in_use" && continue
  echo "removing $vol"
  run podman volume rm "$vol" >/dev/null
done

[[ -z "$dry" ]] && MSYS_NO_PATHCONV=1 wsl -d podman-machine-default -u root -- fstrim / >/dev/null 2>&1
powershell -NoProfile -c '"C: {0:N1} GB free" -f ((Get-PSDrive C).Free/1GB)'
MSYS_NO_PATHCONV=1 wsl -d podman-machine-default -- df -h / | tail -1
