#!/usr/bin/env bash
set -euo pipefail

# Linux server release & differential patch generation script for Dump Android APKs.
#
# Usage:
#   ./scripts/publish_apk_update.sh <signed_apk_path> <version_code> <version_name> <output_dir>
#
# Optional environment variables:
#   HDIFFZ_BIN       Path to hdiffz binary (default: hdiffz)
#   UPDATE_BASE_URL  Base URL where <output_dir> files are served
#                    (default: https://lil-mac.tail9795d9.ts.net/v1/updates/files)
#   MAX_PATCH_VERSIONS  Number of previous archived versions to generate patches for (default: 5)

if [[ $# -lt 4 ]]; then
  echo "Usage: $0 <signed_apk_path> <version_code> <version_name> <output_dir>" >&2
  exit 1
fi

APK_PATH="$1"
VERSION_CODE="$2"
VERSION_NAME="$3"
OUTPUT_DIR="$4"

HDIFFZ_BIN="${HDIFFZ_BIN:-hdiffz}"
UPDATE_BASE_URL="${UPDATE_BASE_URL:-https://lil-mac.tail9795d9.ts.net/v1/updates/files}"
UPDATE_BASE_URL="${UPDATE_BASE_URL%/}"
MAX_PATCH_VERSIONS="${MAX_PATCH_VERSIONS:-5}"

if [[ ! -f "${APK_PATH}" ]]; then
  echo "Error: APK not found at ${APK_PATH}" >&2
  exit 1
fi

if ! [[ "${VERSION_CODE}" =~ ^[0-9]+$ ]]; then
  echo "Error: version_code must be a positive integer (got '${VERSION_CODE}')" >&2
  exit 1
fi

if ! command -v "${HDIFFZ_BIN}" >/dev/null 2>&1; then
  echo "Error: '${HDIFFZ_BIN}' not found in PATH. Install HDiffPatch or set HDIFFZ_BIN." >&2
  exit 1
fi

if command -v sha256sum >/dev/null 2>&1; then
  sha256_file() { sha256sum "$1" | awk '{print $1}'; }
elif command -v shasum >/dev/null 2>&1; then
  sha256_file() { shasum -a 256 "$1" | awk '{print $1}'; }
else
  echo "Error: neither sha256sum nor shasum found." >&2
  exit 1
fi

ARCHIVE_DIR="${OUTPUT_DIR}/archive"
mkdir -p "${OUTPUT_DIR}" "${ARCHIVE_DIR}"

NEW_APK_NAME="dump-v${VERSION_CODE}.apk"
ARCHIVED_NEW_APK="${ARCHIVE_DIR}/${NEW_APK_NAME}"
PUBLIC_NEW_APK="${OUTPUT_DIR}/${NEW_APK_NAME}"

cp -f "${APK_PATH}" "${ARCHIVED_NEW_APK}"
cp -f "${APK_PATH}" "${PUBLIC_NEW_APK}"

FULL_APK_SHA256="$(sha256_file "${PUBLIC_NEW_APK}")"

# Collect up to MAX_PATCH_VERSIONS previous archived APKs sorted by versionCode descending
OLD_VERSION_CODES=()
while IFS= read -r old_ver; do
  [[ -n "${old_ver}" ]] && OLD_VERSION_CODES+=("${old_ver}")
done < <(
  find "${ARCHIVE_DIR}" -maxdepth 1 -type f -name 'dump-v*.apk' -exec basename {} \; 2>/dev/null \
    | sed -n 's/^dump-v\([0-9][0-9]*\)\.apk$/\1/p' \
    | awk -v cur="${VERSION_CODE}" '$1 != cur && $1 < cur' \
    | sort -rn \
    | head -n "${MAX_PATCH_VERSIONS}" || true
)

PATCH_RECORDS_FILE="$(mktemp)"
trap 'rm -f "${PATCH_RECORDS_FILE}"' EXIT

for old_ver in "${OLD_VERSION_CODES[@]}"; do
  old_apk="${ARCHIVE_DIR}/dump-v${old_ver}.apk"
  patch_name="v${old_ver}_to_v${VERSION_CODE}.patch"
  patch_path="${OUTPUT_DIR}/${patch_name}"

  echo "Generating differential patch: ${old_ver} -> ${VERSION_CODE}"
  "${HDIFFZ_BIN}" -f "${old_apk}" "${ARCHIVED_NEW_APK}" "${patch_path}"

  patch_sha256="$(sha256_file "${patch_path}")"
  printf '%s\t%s\t%s\n' "${old_ver}" "${UPDATE_BASE_URL}/${patch_name}" "${patch_sha256}" >> "${PATCH_RECORDS_FILE}"
done

MANIFEST_TMP="${OUTPUT_DIR}/version.json.tmp"
python3 - "${VERSION_CODE}" "${VERSION_NAME}" "${UPDATE_BASE_URL}/${NEW_APK_NAME}" "${FULL_APK_SHA256}" "${PATCH_RECORDS_FILE}" "${MANIFEST_TMP}" <<'PYEOF'
import json
import sys

version_code = int(sys.argv[1])
version_name = sys.argv[2]
full_apk_url = sys.argv[3]
full_apk_sha256 = sys.argv[4]
records_path = sys.argv[5]
out_path = sys.argv[6]

patches = {}
with open(records_path, "r", encoding="utf-8") as f:
    for line in f:
        line = line.rstrip("\n")
        if not line:
            continue
        old_ver, patch_url, patch_sha256 = line.split("\t")
        patches[old_ver] = {
            "patchUrl": patch_url,
            "patchSha256": patch_sha256,
        }

manifest = {
    "latestVersionCode": version_code,
    "latestVersionName": version_name,
    "fullApkUrl": full_apk_url,
    "fullApkSha256": full_apk_sha256,
    "patches": patches,
}

with open(out_path, "w", encoding="utf-8") as f:
    json.dump(manifest, f, indent=2)
    f.write("\n")
PYEOF

mv -f "${MANIFEST_TMP}" "${OUTPUT_DIR}/version.json"
echo "Published ${NEW_APK_NAME} (versionCode=${VERSION_CODE}, versionName=${VERSION_NAME}) to ${OUTPUT_DIR}/version.json"
