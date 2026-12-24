#!/usr/bin/env bash
set -euo pipefail
tag=v2.3.0
sha=4d125b3664f682d2b814c83807a9e079bfbac97d
workflow="$GITHUB_REPOSITORY/.github/workflows/release-v230.yml"
test "$GITHUB_REPOSITORY" = CorbetQ/DockPilot
test "$GITHUB_REF" = refs/heads/release/v2.3.0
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

- **Standard puis root** apparaît dès la connexion. Sur Android, les deux mots de passe sont regroupés dans le même formulaire. Pour changer de compte, ouvrez **Paramètres → Connexion SSH → Changer de compte SSH**.
- **Reconnexion biométrique** sur Android 11 et versions ultérieures. Cochez **Mémoriser avec mon empreinte** pour enregistrer un profil chiffré avec Android Keystore. Une biométrie forte est requise à la réouverture.
- **Affichage Android** adapté aux barres d’état et de navigation, aux découpes d’écran et à la place disponible pour le formulaire.
- **Accès SSH de root** dans les paramètres. Depuis une session standard élevée, vous pouvez autoriser puis révoquer l’accès direct pour l’IP vue par le serveur. Cette option reste désactivée par défaut dans DockPilot. Réservez-la à une IP de confiance et gardez un accès de secours.

### Installation

- **Android ARM64** — Installez l’APK sur Android 8 ou plus récent avec OpenGL ES 3. Depuis la **v2.2.0**, installez-le directement sur la version existante pour conserver vos données. Le certificat est identique.
- **Windows 11 ARM64** — Extrayez tout le ZIP et gardez le dossier `agents` à côté de `DockPilot.exe`.

> **Depuis Android v2.1.0 uniquement** — L’ancienne clé temporaire ne permet pas la mise à jour sur place. Sauvegardez vos exports, notez le profil SSH et vérifiez vos copies avant toute désinstallation.

Les contrôles Android incluent un émulateur Android 15. Le déverrouillage par un capteur biométrique physique reste à valider.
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
  printf 'La [compilation sur main](https://github.com/%s/actions/runs/51671232299) correspond au [commit `%.7s` du tag](https://github.com/%s/commit/%s). La clé permanente a signé l’APK hors du runner. [GitHub Actions](https://github.com/%s/actions/runs/%s) a appliqué et vérifié la signature sur l’APK original, signé l’exécutable Windows et attesté les fichiers.\n' "$GITHUB_REPOSITORY" "$sha" "$GITHUB_REPOSITORY" "$sha" "$GITHUB_REPOSITORY" "$GITHUB_RUN_ID"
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
