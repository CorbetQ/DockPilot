#!/usr/bin/env bash
set -euo pipefail
tag=v2.8.0
sha=e0ee51edd84c33f9d864248cb31723e1b2a7df98
workflow="$GITHUB_REPOSITORY/.github/workflows/release-v280.yml"
test "$GITHUB_REPOSITORY" = CorbetQ/DockPilot
test "$GITHUB_REF" = refs/heads/release/v2.8.0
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
### Nouveautés de DockPilot 2.8.0

- **Clavier Android** — La saisie reste active pendant le redimensionnement de l’écran. Après Retour, touchez de nouveau le champ pour rouvrir le clavier.
- **Supervision par API HTTPS** — Consultez les performances, les conteneurs, les incidents et les mises à jour depuis votre réseau privé ou votre VPN. Cette option en lecture seule utilise un compte `admin` indépendant de Linux. Les modes SSH restent disponibles pour administrer le serveur.
- **Confirmation des interventions** — DockPilot demande une vérification pour les changements sensibles, notamment les déploiements, les suppressions, les modifications Compose et l’ouverture du terminal. Chaque validation est liée à l’action demandée et expire après 60 secondes.

### Avant la mise à jour

Pour les interventions sensibles, configurez une biométrie forte sur Android 11 ou plus récent, ou Windows Hello sur le PC. Windows peut proposer le code PIN. Si l’appareil ne prend pas en charge cette vérification, DockPilot bloque ces interventions. Le contrôle s’applique dans DockPilot. Les autres clients SSH suivent les règles OpenSSH du serveur.

- **Android ARM64** — Installez l’APK sur Android 8 ou plus récent avec OpenGL ES 3. Depuis la v2.2.0, installez-le directement sur la version existante sans la désinstaller. La v2.1.0 utilisait une clé de test différente. Dans ce cas, sauvegardez vos exports et votre profil avant toute désinstallation.
- **Windows 11 ARM64** — Fermez DockPilot et extrayez le ZIP complet dans un nouveau dossier. Conservez le dossier `agents` fourni à côté de `DockPilot.exe`.

### Activer l’API facultative

Dans une session SSH d’administration, ouvrez **Paramètres → API de supervision → Installer ou actualiser l’API HTTPS**. Réservez le port aux appareils autorisés par le pare-feu. Choisissez **Quitter SSH et passer à l’API**, puis remplacez le mot de passe provisoire par un secret unique d’au moins 15 caractères. Le serveur requiert Linux, systemd et Docker local. L’installation de l’application ne modifie pas votre serveur.

[Installation et récupération de l’accès API](https://github.com/CorbetQ/DockPilot/blob/v2.8.0/docs/installation-api.md) · [Comparer SSH et API](https://github.com/CorbetQ/DockPilot/blob/v2.8.0/docs/ssh-ou-api.md)

Les essais couvrent un émulateur Android 15 et un PC Windows ARM64. La vérification biométrique avec un capteur physique reste à tester. Le contrôle RustSec signale [huit dépendances sans maintenance](https://github.com/CorbetQ/DockPilot/actions/runs/51926270969/job/160544867967), déjà présentes dans la version précédente.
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
  printf 'La [compilation sur main](https://github.com/%s/actions/runs/51926270969) correspond au [commit `%.7s` du tag](https://github.com/%s/commit/%s). L’APK a été signé localement avec la clé Android permanente. [GitHub Actions](https://github.com/%s/actions/runs/%s) a appliqué et vérifié la signature sur l’APK original, signé l’exécutable Windows et attesté les fichiers.\n' "$GITHUB_REPOSITORY" "$sha" "$GITHUB_REPOSITORY" "$sha" "$GITHUB_REPOSITORY" "$GITHUB_RUN_ID"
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
