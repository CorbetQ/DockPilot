#!/usr/bin/env bash
set -euo pipefail
tag=v2.2.0
sha=7c41db4106d6272ce27c63c808e8cf83c86439db
workflow="$GITHUB_REPOSITORY/.github/workflows/release-v220.yml"
test "$GITHUB_REPOSITORY" = CorbetQ/DockPilot
test "$GITHUB_REF" = refs/heads/release/v2.2.0
check_tag() {
  test "$(gh api "repos/$GITHUB_REPOSITORY/commits/tags/$tag" --jq .sha)" = "$sha"
}
check_tag
files=(DockPilot-Windows-ARM64.zip DockPilot-Android-ARM64.apk SHA256SUMS.txt provenance.jsonl release-source.json)
sha256sum --check --strict SHA256SUMS.txt
unzip -p DockPilot-Windows-ARM64.zip DockPilot/DockPilot.exe > DockPilot.exe
for item in DockPilot-Windows-ARM64.zip DockPilot.exe DockPilot-Android-ARM64.apk release-source.json SHA256SUMS.txt; do
  gh attestation verify "$item" --bundle provenance.jsonl --repo "$GITHUB_REPOSITORY" \
    --source-digest "$GITHUB_SHA" --source-ref "$GITHUB_REF" --signer-workflow "$workflow"
done
test "$(jq -er .source_commit release-source.json)" = "$sha"
test "$(jq -er .finalization.commit release-source.json)" = "$GITHUB_SHA"
cert=$(jq -er .android.certificate_sha256 release-source.json)
test "$cert" = f61a42f626131d1b2238619c468f90fc346ebf0b4f9763d798724fe070c69b24
marker="<!-- DockPilot $sha / $GITHUB_RUN_ID -->"
{
  echo "$marker"
  cat <<'NOTES'
### Nouveautés

- **Connexion SSH** — Utilisez un compte standard puis passez root avec sudo, sudo sans mot de passe ou su.
- **Conteneurs** — Vérifiez les images sur leur registre et confirmez les mises à jour une par une. Sauvegardez vos volumes avant le déploiement.
- **Notifications Android** — Activez le suivi dans les paramètres pour recevoir les alertes de panne, de surcharge et de mise à jour pendant la session SSH.

### Installation

- **Windows 11 ARM64** — Extrayez tout le ZIP et gardez le dossier `agents` à côté de `DockPilot.exe`.
- **Android ARM64** — Installez l’APK sur Android 8 ou plus récent avec OpenGL ES 3.

> **Transition depuis Android v2.1.0** — L’ancienne clé temporaire ne permet pas la mise à jour sur place. Sauvegardez vos exports, notez le profil SSH et vérifiez vos copies avant toute désinstallation. La v2.2.0 est la première version signée avec la clé permanente.
NOTES
  if [[ "$WINDOWS_TEST" == true ]]; then
    echo
    echo '> Windows utilise une signature de test auto-signée. Un avertissement d’éditeur inconnu est possible. N’ajoutez pas le certificat aux autorités de confiance.'
  fi
  echo
  echo "Empreinte SHA-256 du certificat Android permanent — `$cert`"
  echo
  echo '### Sommes SHA-256'
  echo
  echo '```'
  tr -d '\r' < SHA256SUMS.txt
  echo '```'
  echo
  echo '### Provenance et vérification'
  echo
  echo "Les [binaires du tag](https://github.com/$GITHUB_REPOSITORY/actions/runs/51662739117) proviennent du commit [`7c41db4`](https://github.com/$GITHUB_REPOSITORY/commit/$sha). La clé Android a signé l’APK hors du runner. [GitHub Actions](https://github.com/$GITHUB_REPOSITORY/actions/runs/$GITHUB_RUN_ID) a appliqué et vérifié la signature sur le build original, signé Windows et attesté les fichiers."
  echo
  echo 'Pour cette version, utilisez la référence de finalisation ci-dessous pour vérifier les attestations. Le manifeste signé `release-source.json` relie cette étape au tag et aux archives de compilation.'
  echo
  echo '```sh'
  echo 'gh attestation verify DockPilot-Android-ARM64.apk --bundle provenance.jsonl --repo CorbetQ/DockPilot \'
  echo "  --signer-workflow $workflow --source-ref $GITHUB_REF --source-digest $GITHUB_SHA"
  echo '```'
  echo
  echo 'La même commande fonctionne pour le ZIP Windows, son exécutable extrait, `SHA256SUMS.txt` et `release-source.json`.'
} > notes.md

if gh release view "$tag" --json isDraft,body > existing.json 2>/dev/null; then
  jq -e --arg marker "$marker" '.isDraft and (.body | contains($marker))' existing.json
else
  gh release create "$tag" --verify-tag --draft --title "DockPilot $tag" --notes-file notes.md
fi
gh release upload "$tag" --clobber "${files[@]}"
gh release view "$tag" --json isDraft,assets > assets.json
jq -e '.isDraft and (.assets | length == 5)' assets.json
for file in "${files[@]}"; do
  hash="sha256:$(sha256sum "$file" | cut -d' ' -f1)"
  jq -e --arg file "$file" --arg digest "$hash" \
    'any(.assets[]; .name == $file and .state == "uploaded" and .digest == $digest)' assets.json
done
check_tag
gh release edit "$tag" --notes-file notes.md --draft=false --latest
