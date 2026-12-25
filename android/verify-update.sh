#!/usr/bin/env bash
# Enforce the Android update contract against the latest public APK, including previews.
set -euo pipefail
tools="${ANDROID_TOOLS:-$ANDROID_HOME/build-tools/35.0.0}"
apk=DockPilot-Android-ARM64.apk
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
inspect() {
  "$tools/apksigner" verify --print-certs "$1" > "$work/signers"
  "$tools/aapt" dump badging "$1" > "$work/manifest"
  fp=$(sed -n 's/^Signer #1 certificate SHA-256 digest: //p' "$work/signers")
  code=$(sed -n "s/^package: name='com[.]corbetq[.]dockpilot' versionCode='\\([0-9]*\\)'.*/\\1/p" "$work/manifest")
  if [[ ! "$fp" =~ ^[0-9a-f]{64}$ || ! "$code" =~ ^[1-9][0-9]*$ ]]; then
    echo '::error::Le certificat ou l’identifiant com.corbetq.dockpilot est invalide.' >&2
    exit 1
  fi
}
inspect "$apk"
# Pin the public certificate of the permanent Android identity independently of release order.
if [[ "$GITHUB_REPOSITORY" == CorbetQ/DockPilot && "$fp" != f61a42f626131d1b2238619c468f90fc346ebf0b4f9763d798724fe070c69b24 ]]; then
  echo '::error::Certificat Android permanent inattendu.' >&2
  exit 1
fi
current_fp=$fp
current_code=$code
# v2.1.0 is the only pre-transition build. Exempt exactly its original release asset.
previous=$(gh api --paginate --slurp "repos/$GITHUB_REPOSITORY/releases?per_page=100" |
  jq -er '[.[][] | select(.draft == false) | . as $release | .assets[]
    | select(.name == "DockPilot-Android-ARM64.apk")
    | select($release.id != 496494109 or .id != 936195732)
    | {id, published: $release.published_at}] | sort_by(.published) | last | .id // 0')
if [[ "$previous" == 0 ]]; then
  echo "Première signature permanente. La signature temporaire de la v2.1.0 est incompatible."
  exit 0
fi
[[ "$previous" =~ ^[1-9][0-9]*$ ]]
gh api -H 'Accept: application/octet-stream' "repos/$GITHUB_REPOSITORY/releases/assets/$previous" > "$work/previous.apk"
inspect "$work/previous.apk"
if [[ "$current_fp" != "$fp" ]]; then
  echo '::error::Certificat différent du dernier APK publié. Restaurez la sauvegarde de la clé initiale.' >&2
  exit 1
fi
if [[ "${1:-}" != --certificate-only ]] && (( current_code <= code )); then
  echo '::error::Le versionCode Android doit augmenter à chaque publication.' >&2
  exit 1
fi
echo "Certificat identique à celui de la dernière distribution Android."
if [[ -n "${PREVIOUS_APK:-}" ]]; then
  cp "$work/previous.apk" "$PREVIOUS_APK"
fi
