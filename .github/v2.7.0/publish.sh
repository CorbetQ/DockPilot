#!/usr/bin/env bash
set -euo pipefail
tag=v2.7.0
sha=8478e23089089b95cc783c831725a04a082bb4d6
workflow="$GITHUB_REPOSITORY/.github/workflows/release-v270.yml"
test "$GITHUB_REPOSITORY" = CorbetQ/DockPilot
test "$GITHUB_REF" = refs/heads/release/v2.7.0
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
### Nouveautés de DockPilot 2.7.0

- **Mises à jour et Compose.** Vérifiez les fichiers modifiés, les services interrompus et les données exclues de la sauvegarde avant de confirmer. DockPilot vérifie la stabilité des répliques et distingue les tâches ponctuelles. Si un nouveau conteneur a pu modifier la base, la reprise automatique de l’ancienne image est suspendue.
- **Veille autonome.** Déclarez les services attendus, créez des sondes HTTP ou TCP et planifiez les maintenances. Le relais HTTPS et le témoin externe sont facultatifs. [Configurer la veille](https://github.com/CorbetQ/DockPilot/blob/v2.7.0/docs/veille.md)
- **Suivi du serveur.** Repérez les relevés incomplets, les pics de charge, les partitions qui manquent de place et les incidents. Depuis un incident, consultez les journaux Docker à l’heure de la panne avec un compte habilité.
- **Sauvegardes.** Vérifiez les archives, restaurez une copie isolée et contrôlez une base SQLite avant de décider d’une reprise. [Guide de restauration](https://github.com/CorbetQ/DockPilot/blob/v2.7.0/docs/restauration.md)
- **SSH et confidentialité.** Les profils nommés, le compte de lecture dédié, l’expiration de la session d’administration après 15 minutes d’inactivité, les notifications discrètes et le journal des interventions complètent la protection des accès.
- **Migrations guidées.** L’assistant local distingue les guides complets des cas qui nécessitent une vérification manuelle pour la version choisie.

### Installation et mise à jour

- **Android ARM64** — Installez l’APK sur Android 8 ou plus récent avec OpenGL ES 3. Depuis la v2.2.0, installez la mise à jour sur la version existante sans la désinstaller. La v2.1.0 utilisait une clé différente. Dans ce cas, sauvegardez vos exports et votre profil avant de désinstaller cette ancienne version.
- **Windows 11 ARM64** — Fermez DockPilot, puis extrayez le ZIP complet dans un nouveau dossier. Conservez les deux agents Linux livrés avec cette version à côté de l’exécutable, dans le dossier `agents`.

Les profils existants restent utilisables. Sur une installation neuve, le mode **Lecture** requiert un [compte dédié sur le serveur](https://github.com/CorbetQ/DockPilot/blob/v2.7.0/docs/lecture-seule.md). Pour administrer le serveur, choisissez **Direct** ou **Standard puis root**. Actualisez le collecteur Linux si vous l’utilisez déjà. La veille autonome s’active séparément dans les paramètres.

### Avant d’intervenir sur des données

Prévoyez une interruption pendant la copie à froid et gardez une sauvegarde indépendante du serveur. Exportez séparément les bases externes et vérifiez les exclusions affichées avant le déploiement. Dans l’éditeur Compose, **Restaurer** rétablit les fichiers de configuration et relance les services. Pour récupérer les données, suivez le [guide de restauration](https://github.com/CorbetQ/DockPilot/blob/v2.7.0/docs/restauration.md).

Le contrôle RustSec de cette compilation n’a relevé aucune vulnérabilité connue dans les dépendances analysées. [Huit avertissements de maintenance](https://github.com/CorbetQ/DockPilot/actions/runs/51855026839/job/160316532549) restent à suivre.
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
  printf 'La [compilation sur main](https://github.com/%s/actions/runs/51855026839) correspond au [commit `%.7s` du tag](https://github.com/%s/commit/%s). L’APK a été signé localement avec la clé Android permanente. [GitHub Actions](https://github.com/%s/actions/runs/%s) a appliqué et vérifié la signature sur l’APK original, signé l’exécutable Windows et attesté les fichiers.\n' "$GITHUB_REPOSITORY" "$sha" "$GITHUB_REPOSITORY" "$sha" "$GITHUB_REPOSITORY" "$GITHUB_RUN_ID"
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
