#!/usr/bin/env bash
set -euo pipefail
REPOSITORY='vouldvel1/llama-workbench'
DESTINATION="$HOME/.local/share/llama-workbench"
VERSION=latest
ARCHIVE_PATH=''
CHECKSUM_PATH=''
NO_LAUNCH=0
NO_PATH=0
while [[ $# -gt 0 ]]; do
 case "$1" in
  --repo) REPOSITORY="$2"; shift 2 ;;
  --dir) DESTINATION="$2"; shift 2 ;;
  --version) VERSION="$2"; shift 2 ;;
  --archive) ARCHIVE_PATH="$2"; shift 2 ;;
  --checksum) CHECKSUM_PATH="$2"; shift 2 ;;
  --no-launch) NO_LAUNCH=1; shift ;;
  --no-path) NO_PATH=1; shift ;;
  *) echo "Unknown option: $1" >&2; exit 2 ;;
 esac
done
for TOOL in tar sha256sum mktemp; do command -v "$TOOL" >/dev/null || { echo "Required command: $TOOL" >&2; exit 1; }; done
TEMP_ROOT="$(cd -- "${TMPDIR:-/tmp}" && pwd -P)"
SCRATCH="$(mktemp -d "$TEMP_ROOT/llama-workbench.XXXXXXXX")"
cleanup(){ case "$SCRATCH" in "$TEMP_ROOT"/llama-workbench.*) rm -rf -- "$SCRATCH" ;; esac; }
trap cleanup EXIT
case "$(uname -m)" in x86_64) PLATFORM=linux-x86_64 ;; aarch64|arm64) PLATFORM=linux-aarch64 ;; *) echo "Unsupported architecture" >&2; exit 1 ;; esac
ASSET="llama-workbench-$PLATFORM.tar.gz"
ARCHIVE="$SCRATCH/$ASSET"
SUMS="$SCRATCH/SHA256SUMS"
if [[ -n "$ARCHIVE_PATH" ]]; then
 [[ -n "$CHECKSUM_PATH" ]] || { echo 'A checksum file is required for a local archive.' >&2; exit 1; }
 cp -- "$ARCHIVE_PATH" "$ARCHIVE"; cp -- "$CHECKSUM_PATH" "$SUMS"
else
 [[ "$REPOSITORY" =~ ^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$ ]] || { echo 'The GitHub repository has not been configured.' >&2; exit 1; }
 [[ "$VERSION" == latest || "$VERSION" =~ ^v[0-9]+\.[0-9]+\.[0-9]+([.-][A-Za-z0-9.-]+)?$ ]] || { echo 'Use latest or a version such as v2.4.1.' >&2; exit 1; }
 command -v curl >/dev/null || { echo 'Install curl and retry.' >&2; exit 1; }
 if [[ "$VERSION" == latest ]]; then BASE="https://github.com/$REPOSITORY/releases/latest/download"; else BASE="https://github.com/$REPOSITORY/releases/download/$VERSION"; fi
 echo 'Downloading Llama Workbench...'
 curl --fail --location --retry 3 "$BASE/$ASSET" -o "$ARCHIVE"
 curl --fail --location --retry 3 "$BASE/SHA256SUMS" -o "$SUMS"
fi
EXPECTED="$(awk -v asset="$ASSET" '$2==asset {gsub(/\r/,"",$1); print $1}' "$SUMS")"
[[ "$EXPECTED" =~ ^[a-fA-F0-9]{64}$ ]] || { echo 'The release has no valid TAR checksum.' >&2; exit 1; }
printf '%s  %s\n' "$EXPECTED" "$ARCHIVE" | sha256sum --check --status || { echo 'Checksum mismatch. Nothing was installed.' >&2; exit 1; }
mapfile -t FILES < <(tar -tzf "$ARCHIVE")
for FILE in "${FILES[@]}"; do
 case "$FILE" in /*|..|../*|*/../*|*/..|.git/*|*/.git/*|*/data/*|models/*|installed/*|.backups/*) echo "Unexpected archive entry: $FILE" >&2; exit 1 ;; esac
done
if tar -tvzf "$ARCHIVE" | grep -E '^[lh]' >/dev/null; then echo 'Unexpected link in release archive.' >&2; exit 1; fi
mkdir -- "$SCRATCH/program"
tar -xzf "$ARCHIVE" -C "$SCRATCH/program"
[[ -f "$SCRATCH/program/llama-workbench" && -f "$SCRATCH/program/package.json" ]] || { echo 'Not a Workbench release.' >&2; exit 1; }
grep -Eq '"name"[[:space:]]*:[[:space:]]*"llama-workbench"' "$SCRATCH/program/package.json" || { echo 'Not a Workbench release.' >&2; exit 1; }
if [[ -d "$DESTINATION" && -n "$(ls -A -- "$DESTINATION")" ]]; then
 [[ -f "$DESTINATION/package.json" ]] && grep -Eq '"name"[[:space:]]*:[[:space:]]*"llama-workbench"' "$DESTINATION/package.json" || { echo 'The destination contains another project. Choose a different folder.' >&2; exit 1; }
 if [[ -f "${LLAMA_MANAGER_DATA:-$DESTINATION/llama-manager/data}/site-state.json" ]]; then if [[ -x "$DESTINATION/llama-workbench" ]]; then "$DESTINATION/llama-workbench" --home "$DESTINATION" stop-site; else bash "$DESTINATION/llama.sh" --stop-site; fi; fi
fi
mkdir -p -- "$DESTINATION"
DESTINATION="$(cd -- "$DESTINATION" && pwd)"
BACKUP="$DESTINATION/.backups/update-$(date -u +%Y%m%d-%H%M%S)-$$"
WRITTEN=()
EXISTED=()
rollback(){
 local INDEX FILE
 for ((INDEX=${#WRITTEN[@]}-1; INDEX>=0; INDEX--)); do
  FILE="${WRITTEN[$INDEX]}"
  if [[ "${EXISTED[$INDEX]}" == 1 ]]; then cp -p -- "$BACKUP/$FILE" "$DESTINATION/$FILE"; else rm -f -- "$DESTINATION/$FILE"; fi
 done
}
for FILE in "${FILES[@]}"; do
 [[ -f "$SCRATCH/program/$FILE" ]] || continue
 if [[ -f "$DESTINATION/$FILE" ]]; then
  mkdir -p -- "$BACKUP/$(dirname -- "$FILE")"
  cp -p -- "$DESTINATION/$FILE" "$BACKUP/$FILE" || { rollback; exit 1; }
  EXISTED+=(1)
 else EXISTED+=(0); fi
 WRITTEN+=("$FILE")
 mkdir -p -- "$DESTINATION/$(dirname -- "$FILE")" || { rollback; exit 1; }
 cp -p -- "$SCRATCH/program/$FILE" "$DESTINATION/$FILE" || { rollback; exit 1; }
done
if [[ "$NO_PATH" == 0 ]]; then bash "$DESTINATION/register-command.sh"; fi
echo "Installed Llama Workbench in $DESTINATION"
if [[ "$NO_LAUNCH" == 0 ]]; then
 if [[ -r /dev/tty ]]; then bash "$DESTINATION/llama.sh" </dev/tty; else echo 'Run llama-workbench in a new terminal.'; fi
fi
