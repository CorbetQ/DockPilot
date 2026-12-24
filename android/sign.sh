#!/usr/bin/env bash
# The signing job receives only an unsigned APK and GitHub Actions secrets.
set -euo pipefail
umask 077
tools="${ANDROID_TOOLS:-$ANDROID_HOME/build-tools/35.0.0}"
work=$(mktemp -d "${RUNNER_TEMP:-/tmp}/dockpilot-sign.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
store="$work/signing.p12"
apk=DockPilot-Android-ARM64.apk
if [[ -n "${ANDROID_SIGNING_P12:-}" ]]; then
  if [[ -n "${STORE:-}${STORE_PASS:-}${KEY_ALIAS:-}${KEY_PASS:-}" ]]; then
    echo "::error::Deux configurations de signature Android. Conservez une seule identité." >&2
    exit 1
  fi
  # The whole transfer copy is a secret. The separate offline backup has its own password.
  printf '%s' "$ANDROID_SIGNING_P12" | base64 --decode > "$store"
  args=(--ks-type PKCS12 --ks-pass pass: --key-pass pass:)
else
  # Also support an existing, password-protected JKS or PKCS12.
  : "${STORE:?Clé Android permanente manquante}" "${STORE_PASS:?Mot de passe absent}" "${KEY_ALIAS:?Alias absent}"
  export KEY_PASS="${KEY_PASS:-$STORE_PASS}"
  printf '%s' "$STORE" | base64 --decode > "$store"
  args=(--ks-key-alias "$KEY_ALIAS" --ks-pass env:STORE_PASS --key-pass env:KEY_PASS)
fi
unset ANDROID_SIGNING_P12 STORE
"$tools/apksigner" sign --ks "$store" "${args[@]}" --out "$apk" unsigned.apk
unset KEY_PASS STORE_PASS
"$tools/apksigner" verify --print-certs "$apk" > "$work/verification"
fingerprint=$(sed -n 's/^Signer #1 certificate SHA-256 digest: //p' "$work/verification")
[[ "$fingerprint" =~ ^[0-9a-f]{64}$ ]]
if [[ "$fingerprint" == 1cb3d43024c3b000fe88fc9821047fe9336a291f341bbaadc07805d8f817ca37 ]] ||
    grep -Eq '^Signer #2 |^Signer #1 certificate DN: CN=DockPilot Android Test$' "$work/verification"; then
  echo '::error::Certificat de test ou signature multiple refusée.' >&2
  exit 1
fi
printf 'Certificat Android SHA-256 — %s\n' "$fingerprint" | tee -a "${GITHUB_STEP_SUMMARY:-/dev/null}"
printf 'fingerprint=%s\n' "$fingerprint" >> "${GITHUB_OUTPUT:-/dev/null}"
