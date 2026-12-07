#!/usr/bin/env bash
set -euo pipefail

# Builds signed update packages for macOS, Windows (from latest GH Actions run or --windows-dir),
# and Android, generates latest.json + android.json, and uploads them to the D330 relay server.
#
# Usage:
#   bash deploy/publish-update.sh "Release notes here"
#   bash deploy/publish-update.sh "Release notes" --windows-dir /path/to/downloaded/artifacts

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CLIENT_DIR="${REPO_ROOT}/apps/client"
KEY_FILE="${TAURI_KEY_FILE:-/Users/kirito/.tauri/dump-updater.key}"
D330_HOST="${D330_HOST:-kiritoodomoru@100.108.240.124}"
BASE_URL="${DUMP_BASE_URL:-https://lil-mac.tail9795d9.ts.net}"

NOTES="Bug fixes and improvements"
WINDOWS_DIR=""

while [[ $# -gt 0 ]]; do
  case "$1" in
    --windows-dir)
      WINDOWS_DIR="$2"
      shift 2
      ;;
    *)
      NOTES="$1"
      shift
      ;;
  esac
done

VERSION="$(python3 -c "import json; print(json.load(open('${CLIENT_DIR}/src-tauri/tauri.conf.json'))['version'])")"
echo "Publishing Dump v${VERSION} update..."

if [[ ! -f "${KEY_FILE}" ]]; then
  echo "Missing signing key at ${KEY_FILE}" >&2
  exit 1
fi

export PATH="${HOME}/.cargo/bin:/opt/homebrew/opt/openjdk@21/bin:${PATH}"
export JAVA_HOME="${JAVA_HOME:-/opt/homebrew/opt/openjdk@21/libexec/openjdk.jdk/Contents/Home}"
export ANDROID_HOME="${ANDROID_HOME:-/Users/kirito/Library/Android/sdk}"
export NDK_HOME="${NDK_HOME:-/Users/kirito/Library/Android/sdk/ndk/27.2.12479018}"

STAGE_DIR="$(mktemp -d /tmp/dump-publish-XXXXXX)"
trap 'rm -rf "${STAGE_DIR}"' EXIT

# 1. Build signed macOS updater tarball (.app.tar.gz + .sig)
echo "[1/4] Building signed macOS updater bundle..."
(
  cd "${CLIENT_DIR}"
  export TAURI_SIGNING_PRIVATE_KEY="$(cat "${KEY_FILE}")"
  export TAURI_SIGNING_PRIVATE_KEY_PASSWORD=""
  npx tauri build --bundles app
)
MAC_TAR="${REPO_ROOT}/target/release/bundle/macos/Dump.app.tar.gz"
MAC_SIG="${MAC_TAR}.sig"
MAC_OUT_NAME="Dump-v${VERSION}-darwin-aarch64.app.tar.gz"
cp "${MAC_TAR}" "${STAGE_DIR}/${MAC_OUT_NAME}"
MAC_SIG_STR="$(tr -d '\n' < "${MAC_SIG}")"

# 2. Fetch or read signed Windows NSIS installer (.exe + .sig)
echo "[2/4] Collecting signed Windows NSIS installer..."
if [[ -z "${WINDOWS_DIR}" ]]; then
  WINDOWS_DIR="${STAGE_DIR}/win-dl"
  RUN_ID="$(gh run list --repo Kiritoodomoru/dump --workflow build-windows.yml --status success --limit 1 --json databaseId --jq '.[0].databaseId')"
  if [[ -z "${RUN_ID}" ]]; then
    echo "No successful Windows CI run found. Trigger build-windows.yml or pass --windows-dir." >&2
    exit 1
  fi
  gh run download "${RUN_ID}" --repo Kiritoodomoru/dump -n dump-windows -D "${WINDOWS_DIR}"
fi
WIN_EXE="$(find "${WINDOWS_DIR}" -name '*setup.exe' | head -n1)"
WIN_SIG="${WIN_EXE}.sig"
if [[ ! -f "${WIN_EXE}" || ! -f "${WIN_SIG}" ]]; then
  echo "Missing Windows setup.exe or .sig in ${WINDOWS_DIR}" >&2
  exit 1
fi
WIN_OUT_NAME="Dump-v${VERSION}-windows-setup.exe"
cp "${WIN_EXE}" "${STAGE_DIR}/${WIN_OUT_NAME}"
WIN_SIG_STR="$(tr -d '\n' < "${WIN_SIG}")"

# 3. Build stripped release Android APK & compute SHA-256
echo "[3/4] Building stripped release Android APK..."
(
  cd "${CLIENT_DIR}"
  cp -r android-overlay/* src-tauri/gen/android/app/
  npx tauri android build --apk --target aarch64
)
APK_SRC="${CLIENT_DIR}/src-tauri/gen/android/app/build/outputs/apk/universal/release/app-universal-release.apk"
APK_OUT_NAME="Dump-v${VERSION}-android.apk"
cp "${APK_SRC}" "${STAGE_DIR}/${APK_OUT_NAME}"
APK_SHA256="$(shasum -a 256 "${STAGE_DIR}/${APK_OUT_NAME}" | awk '{print $1}')"

# 4. Write latest.json and android.json manifests
PUB_DATE="$(date -u +"%Y-%m-%dT%H:%M:%SZ")"
python3 - <<PYEOF
import json

latest = {
    "version": "${VERSION}",
    "notes": """${NOTES}""",
    "pub_date": "${PUB_DATE}",
    "platforms": {
        "darwin-aarch64": {
            "signature": "${MAC_SIG_STR}",
            "url": "${BASE_URL}/v1/updates/files/${MAC_OUT_NAME}",
        },
        "windows-x86_64": {
            "signature": "${WIN_SIG_STR}",
            "url": "${BASE_URL}/v1/updates/files/${WIN_OUT_NAME}",
        },
    },
}
with open("${STAGE_DIR}/latest.json", "w") as f:
    json.dump(latest, f, indent=2)

android = {
    "version": "${VERSION}",
    "notes": """${NOTES}""",
    "url": "${BASE_URL}/v1/updates/files/${APK_OUT_NAME}",
    "sha256": "${APK_SHA256}",
}
with open("${STAGE_DIR}/android.json", "w") as f:
    json.dump(android, f, indent=2)

ver_parts = [int(p) for p in "${VERSION}".split("-")[0].split(".")]
version_code = ver_parts[0] * 1_000_000 + ver_parts[1] * 1_000 + ver_parts[2]
version_manifest = {
    "latestVersionCode": version_code,
    "latestVersionName": "${VERSION}",
    "notes": """${NOTES}""",
    "fullApkUrl": "${BASE_URL}/v1/updates/files/${APK_OUT_NAME}",
    "fullApkSha256": "${APK_SHA256}",
    "patches": {},
}
with open("${STAGE_DIR}/version.json", "w") as f:
    json.dump(version_manifest, f, indent=2)
PYEOF

echo "[4/4] Uploading update artifacts to ${D330_HOST}:/tmp/dump-updates/..."
ssh "${D330_HOST}" "mkdir -p /tmp/dump-updates"
rsync -avz "${STAGE_DIR}/" "${D330_HOST}:/tmp/dump-updates/"

echo ""
echo "Uploaded! Activate the update on the D330 with:"
echo "  ssh -t ${D330_HOST} \"sudo mkdir -p /var/lib/dump/updates && sudo mv /tmp/dump-updates/* /var/lib/dump/updates/ && sudo chown -R dump:dump /var/lib/dump/updates\""
