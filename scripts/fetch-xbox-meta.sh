#!/usr/bin/env bash
# Downloads the Xbox community error database and refreshes the bundled
# snapshot in src-tauri/resources/xbox-meta/.
#
# Every file is fetched into a scratch directory and verified (formatVersion 2
# plus the manifest's base64url SHA-256 hash) before anything is installed, so a
# broken or tampered download can never replace the committed snapshot.
#
# Usage: scripts/fetch-xbox-meta.sh
# Override the upstream with XBOX_META_BASE_URL if needed.
set -euo pipefail

BASE_URL="${XBOX_META_BASE_URL:-https://errors.xboxresearch.com/}"
BASE_URL="${BASE_URL%/}"

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DEST="$(dirname "$SCRIPT_DIR")/src-tauri/resources/xbox-meta"

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

die() {
    echo "fetch-xbox-meta: $*" >&2
    exit 1
}

for tool in curl jq python3; do
    command -v "$tool" >/dev/null 2>&1 || die "$tool fehlt"
done

echo "Lade $BASE_URL/meta.json ..."
curl -fsS --max-time 30 -o "$TMP/meta.json" "$BASE_URL/meta.json" ||
    die "meta.json konnte nicht geladen werden"

jq -e '.formatVersion == 2' "$TMP/meta.json" >/dev/null ||
    die "meta.json: formatVersion ist nicht 2"

jq -e '[.items[].metaType] | (index("PostCodes") != null and index("ErrorMasks") != null and index("OSErrors") != null)' \
    "$TMP/meta.json" >/dev/null ||
    die "meta.json: PostCodes/ErrorMasks/OSErrors fehlen"

# Upstream hashes are base64url SHA-256 while sha256sum only prints hex, so the
# comparison is done in an isolated Python one-liner (path passed as argument).
read -r -d '' VERIFY_PY <<'PY' || true
import base64, hashlib, sys
path, expected = sys.argv[1], sys.argv[2].rstrip("=")
digest = hashlib.sha256(open(path, "rb").read()).digest()
actual = base64.urlsafe_b64encode(digest).decode().rstrip("=")
if actual != expected:
    print(f"hash mismatch: {path}: erwartet {expected}, erhalten {actual}", file=sys.stderr)
    sys.exit(1)
PY

VERIFIED=()
while IFS=$'\t' read -r meta_type path hash; do
    case "$path" in
        "" | */* | *\\* | "." | "..") die "unsicherer Pfad in meta.json: $path" ;;
    esac
    echo "Lade $path ($meta_type) ..."
    curl -fsS --max-time 60 -o "$TMP/$path" "$BASE_URL/$path" ||
        die "$path konnte nicht geladen werden"
    python3 -I -c "$VERIFY_PY" "$TMP/$path" "$hash" ||
        die "$path: Hash-Prüfung fehlgeschlagen"
    VERIFIED+=("$path")
done < <(jq -r '.items[] | [.metaType, .path, .hash] | @tsv' "$TMP/meta.json")

[ "${#VERIFIED[@]}" -gt 0 ] || die "meta.json listet keine Dateien"

mkdir -p "$DEST"
install -m 0644 "$TMP/meta.json" "$DEST/meta.json"
for path in "${VERIFIED[@]}"; do
    install -m 0644 "$TMP/$path" "$DEST/$path"
done

echo "OK: meta.json + ${#VERIFIED[@]} CSV-Datei(en) in $DEST"
ls -l "$DEST"
