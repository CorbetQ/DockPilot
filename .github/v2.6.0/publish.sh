#!/usr/bin/env bash
set -euo pipefail
tag=v2.6.0
sha=57b98135f72a4b7172dfbd71a731ad3eec9cc9b2
workflow="$GITHUB_REPOSITORY/.github/workflows/release-v260.yml"
test "$GITHUB_REPOSITORY" = CorbetQ/DockPilot
test "$GITHUB_REF" = refs/heads/release/v2.6.0
check_tag() {
  test "$(gh api "repos/$GITHUB_REPOSITORY/commits/tags/$tag" --jq .sha)" = "$sha"
}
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

- **Procédures officielles automatiques** — Dans **Projets → Migrer**, choisissez la version puis **Préparer le plan**. DockPilot recherche les notes du tag pour 20 services référencés. Pour Immich, Nextcloud et Paperless-ngx, il consulte aussi les guides dédiés disponibles. Un passage d’Immich v3 à v4.0.1 inclut le guide v4 et les notes de v4.0.0.
- **IA locale** — Consultez les sources et les extraits liés à chaque contrôle. Les consignes sont classées sur votre appareil, sans exécuter les commandes du texte. Les notes personnelles restent facultatives. Si GitHub est indisponible ou si l’image est inconnue, l’assistant vous le signale.
- **Sauvegarde automatique avant déploiement** — Chaque palier de migration et chaque actualisation complète sauvegardent la configuration et les montages persistants en écriture du projet. Une mise à jour individuelle sauvegarde les données montées du conteneur concerné. L’agent vérifie les archives par SHA-256. Une erreur de copie bloque le déploiement.

**Prévoyez une interruption pendant la copie à froid** et assez d’espace sur le serveur. L’import utilise `curl` et les sauvegardes nécessitent GNU tar. Les archives privées restent sur le serveur, sans chiffrement ni suppression automatique. Gardez une copie indépendante, notamment pour les bases externes, les montages en lecture seule et les fichiers hors volume. Le bouton **Restaurer** de l’éditeur ne rétablit pas les données. [Guide des sauvegardes](https://github.com/CorbetQ/DockPilot/blob/v2.6.0/README.md#sauvegardes-automatiques-avant-mise-à-jour)

### Installation

- **Android ARM64** — Installez l’APK sur Android 8 ou plus récent avec OpenGL ES 3. Depuis la v2.2.0, vous pouvez l’installer directement sur la version existante pour conserver vos données.
- **Windows 11 ARM64** — Fermez DockPilot, extrayez le ZIP complet dans un nouveau dossier et gardez le dossier `agents` à côté de `DockPilot.exe`.

> **Depuis Android v2.1.0 uniquement** — L’ancienne clé temporaire ne permet pas la mise à jour sur place. Sauvegardez vos exports, notez le profil SSH et vérifiez vos copies avant toute désinstallation.
NOTES
  if [[ "$WINDOWS_TEST" == true ]]; then
    echo
    echo '> Windows utilise une signature de test auto-signée. Un avertissement d’éditeur inconnu est possible. N’ajoutez pas le certificat aux autorités de confiance.'
  fi
  echo
  printf 'Empreinte SHA-256 du certificat Android permanent — `%s`\n' "$cert"
  echo
  echo '### Sommes SHA-256'
  echo
  echo '```'
  tr -d '\r' < SHA256SUMS.txt
  echo '```'
  echo
  echo '### Provenance et vérification'
  echo
  printf 'La [compilation sur main](https://github.com/%s/actions/runs/51808827201) correspond au [commit `%.7s` du tag](https://github.com/%s/commit/%s). L’APK a été signé localement avec la clé Android permanente. [GitHub Actions](https://github.com/%s/actions/runs/%s) a appliqué et vérifié la signature sur l’APK original, signé l’exécutable Windows et attesté les fichiers.\n' "$GITHUB_REPOSITORY" "$sha" "$GITHUB_REPOSITORY" "$sha" "$GITHUB_REPOSITORY" "$GITHUB_RUN_ID"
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

# Create the tag only once every deliverable has passed verification.
# Use the workflow token so this release does not launch a duplicate build.
test "$(gh api "repos/$GITHUB_REPOSITORY/commits/main" --jq .sha)" = "$sha"
if ! gh api "repos/$GITHUB_REPOSITORY/git/ref/tags/$tag" --silent 2>/dev/null; then
  gh api --method POST "repos/$GITHUB_REPOSITORY/git/refs" \
    -f ref="refs/tags/$tag" -f sha="$sha" --silent
fi
check_tag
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
