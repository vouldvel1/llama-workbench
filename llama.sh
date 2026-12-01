#!/usr/bin/env bash
set -euo pipefail
DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
cd -- "$DIR"
if ! command -v node >/dev/null 2>&1 || [ "$(node -p 'Number(process.versions.node.split(".")[0])')" -lt 22 ]; then
  echo 'Workbench requires Node.js 22+. Install it using your system package manager? [y/N]'
  read -r answer
  [[ "$answer" == y ]] || exit 1
  if [[ -f /run/ostree-booted ]]; then
    echo 'Atomic/OSTree: run Workbench inside toolbox/distrobox and install Node.js there.' >&2; exit 1
  elif command -v pacman >/dev/null 2>&1; then sudo pacman -S --needed nodejs npm
  elif command -v dnf >/dev/null 2>&1; then sudo dnf install -y nodejs npm
  elif command -v apt-get >/dev/null 2>&1; then sudo apt-get update; sudo apt-get install -y nodejs npm
  elif command -v zypper >/dev/null 2>&1; then sudo zypper --non-interactive install nodejs22 npm22
  elif command -v apk >/dev/null 2>&1; then sudo apk add nodejs npm
  else echo 'Install Node.js 22+ from https://nodejs.org then run this launcher again.' >&2; exit 1
  fi
  if ! command -v node >/dev/null 2>&1 || [ "$(node -p 'Number(process.versions.node.split(".")[0])')" -lt 22 ]; then
    echo 'The distribution installed an older Node.js. Install Node.js 22+ from https://nodejs.org then retry.' >&2; exit 1
  fi
fi
if [ "$#" -eq 0 ]; then exec node "$DIR/llama-manager/manager.mjs" --choose-ui; fi
exec node "$DIR/llama-manager/manager.mjs" "$@"
