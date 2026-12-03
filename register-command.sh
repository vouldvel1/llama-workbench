#!/usr/bin/env bash
set -euo pipefail
APP_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
BIN_DIR="${HOME}/.local/bin"
NO_PATH=0
while [[ $# -gt 0 ]]; do
 case "$1" in
  --bin-dir) BIN_DIR="$2"; shift 2 ;;
  --no-path) NO_PATH=1; shift ;;
  *) echo "Unknown option: $1" >&2; exit 2 ;;
 esac
done
mkdir -p -- "$BIN_DIR"
COMMAND="$BIN_DIR/llama-workbench"
if [[ -e "$COMMAND" || -L "$COMMAND" ]]; then
 if [[ "$(readlink -f -- "$COMMAND" 2>/dev/null || true)" != "$APP_DIR/bin/llama-workbench" ]]; then
  if [[ ! -L "$COMMAND" ]]; then echo "A different command already exists: $COMMAND" >&2; exit 1; fi
  mkdir -p -- "$APP_DIR/.backups"
  cp -P -- "$COMMAND" "$APP_DIR/.backups/command-$(date -u +%Y%m%d-%H%M%S)-$$"
 fi
fi
chmod +x -- "$APP_DIR/bin/llama-workbench"
ln -sfn -- "$APP_DIR/bin/llama-workbench" "$COMMAND"
if [[ "$NO_PATH" == 0 ]]; then
 mkdir -p -- "$APP_DIR/.backups"
 PROFILES=("$HOME/.profile")
 [[ ! -f "$HOME/.bashrc" ]] || PROFILES+=("$HOME/.bashrc")
 if [[ -f "$HOME/.zshrc" || "${SHELL:-}" == */zsh ]]; then PROFILES+=("$HOME/.zshrc"); fi
 for PROFILE in "${PROFILES[@]}"; do
  if ! grep -qF '# llama-workbench PATH' "$PROFILE" 2>/dev/null; then
   [[ ! -f "$PROFILE" ]] || cp -p -- "$PROFILE" "$APP_DIR/.backups/$(basename "$PROFILE")-$(date -u +%Y%m%d-%H%M%S)-$$"
   printf '\n# llama-workbench PATH\ncase ":$PATH:" in *":$HOME/.local/bin:"*) ;; *) export PATH="$HOME/.local/bin:$PATH" ;; esac\n' >> "$PROFILE"
  fi
 done
 if [[ "${SHELL:-}" == */fish || -d "$HOME/.config/fish" ]]; then
  mkdir -p -- "$HOME/.config/fish/conf.d"
  printf 'fish_add_path --prepend "$HOME/.local/bin"\n' > "$HOME/.config/fish/conf.d/llama-workbench.fish"
 fi
fi
printf 'Terminal command: llama-workbench\nWebsite: llama-workbench web\nOpen a new terminal after first installation.\n'
