# DockPilot 2.0 pour Windows 11 ARM64

DockPilot permet de surveiller et d’administrer les services Docker d’un serveur Linux depuis un PC Windows ARM64. L’application de bureau et l’auxiliaire Linux sont écrits en Rust. L’interface native utilise egui et eframe avec Direct3D 12 sous Windows. Vous pouvez lancer la démo sans serveur, puis vous connecter par SSH lorsque vous êtes prêt.

## Télécharger et vérifier la version portable

1. Connectez-vous à GitHub et ouvrez [DockPilot Windows ARM64 dans GitHub Actions](https://github.com/CorbetQ/DockPilot/actions/workflows/windows-arm64.yml).
2. Choisissez une exécution réussie de la branche `main`, vérifiez le commit et consultez le résumé de la signature. Dans **Artifacts**, téléchargez **DockPilot-Windows-ARM64**. Seul cet artefact regroupe le programme Windows et les deux auxiliaires Linux.
3. Extrayez l’archive fournie par GitHub dans un dossier vide. Vous devez y trouver `DockPilot-Windows-ARM64.zip`, `SHA256SUMS.txt` et l’attestation `provenance.jsonl`. Si l’artefact manque, vérifiez que l’étape de signature a réussi et que le téléchargement n’a pas expiré.

Ouvrez PowerShell dans ce dossier. Vérifiez la somme de contrôle du ZIP intérieur et comparez-la également à celle du résumé de l’exécution GitHub.

```powershell
$zip = ".\DockPilot-Windows-ARM64.zip"
$hash = (Get-FileHash $zip -Algorithm SHA256).Hash
$expected = ((Get-Content .\SHA256SUMS.txt -Raw).Trim() -split '\s+')[0]
if ($hash -ne $expected) { throw "Somme SHA-256 incorrecte" }
$hash
```

GitHub Actions atteste le ZIP et l’exécutable puis vérifie leur provenance avec le commit de la compilation. Une [version récente de GitHub CLI](https://cli.github.com/) permet de vérifier que les fichiers proviennent du dépôt attendu. Utilisez `gh auth login` si nécessaire.

```powershell
gh attestation verify $zip --repo CorbetQ/DockPilot --bundle .\provenance.jsonl --source-ref refs/heads/main --signer-workflow CorbetQ/DockPilot/.github/workflows/windows-arm64.yml
if ($LASTEXITCODE -ne 0) { throw "Provenance du ZIP non vérifiée" }
Expand-Archive -LiteralPath $zip -DestinationPath .\Application
$exe = ".\Application\DockPilot\DockPilot.exe"
gh attestation verify $exe --repo CorbetQ/DockPilot --bundle .\provenance.jsonl --source-ref refs/heads/main --signer-workflow CorbetQ/DockPilot/.github/workflows/windows-arm64.yml
if ($LASTEXITCODE -ne 0) { throw "Provenance de l’exécutable non vérifiée" }
Get-AuthenticodeSignature $exe | Format-List Status,StatusMessage,SignerCertificate,TimeStamperCertificate
```

### Comprendre la signature Windows

L’attestation GitHub documente l’origine de la compilation. Windows évalue séparément la signature Authenticode de `DockPilot.exe` et la confiance accordée à son éditeur.

- **Signature de test** — En l’absence de certificat PFX configuré, le workflow crée un certificat auto-signé `DockPilot Test Build` et joint `SIGNATURE-TEST.txt`. Windows peut afficher un éditeur inconnu ou une chaîne non approuvée. **N’installez jamais ce certificat de test dans les autorités racines de confiance.** Réservez cette version aux essais si vous avez vérifié sa provenance.
- **Signature avec certificat PFX** — Lorsqu’un certificat de signature de code est configuré, le workflow exige une signature SHA‑256 valide et horodatée. Vérifiez que Windows affiche `Valid` et que l’éditeur correspond à celui attendu. La réputation SmartScreen reste une vérification distincte.

En cas d’empreinte de fichier incorrecte, de signature altérée ou d’origine inattendue, interrompez le lancement.

## Premier lancement et connexion SSH

**Extrayez tout le ZIP intérieur** si vous n’avez pas utilisé les commandes précédentes. Dans le dossier `DockPilot`, gardez `DockPilot.exe` et le sous-dossier `agents` ensemble. Lancez l’exécutable. **Explorer la démo** ouvre un serveur fictif. Toutes les modifications de la démo restent en mémoire et disparaissent en quittant la session. Le terminal réel et les transferts de fichiers sont réservés aux connexions SSH.

### Préparer le serveur

| Fonction | Prérequis |
| --- | --- |
| Connexion | Linux x86_64 ou ARM64, SSH accessible depuis le PC sur le réseau local ou via un VPN, compte autorisé à gérer Docker |
| Auxiliaire temporaire | Dossier personnel du compte SSH accessible en écriture et autorisant l’exécution, shell compatible et outils usuels dont `uname`, `mktemp`, `cat`, `wc` et `chmod` |
| Conteneurs | Client Docker et Docker Engine local accessible sur `/var/run/docker.sock` |
| Projets | Module Docker Compose v2 et permissions sur les fichiers concernés et sur `/opt/dockpilot` |
| Suivi continu facultatif | Accès root, systemd et espace libre pour la base SQLite locale |

Pour contrôler les principaux prérequis, utilisez une console de confiance du serveur avec le compte prévu.

```sh
uname -m
docker --host unix:///var/run/docker.sock version
docker compose version
```

Docker reste sur le serveur. Seul le port SSH est nécessaire à l’administration. Une interface web de service doit aussi être accessible depuis le navigateur du PC. Gardez le socket Docker privé. Un accès à ce socket permet de prendre un contrôle très étendu sur le serveur.

### Vérifier l’identité du serveur

1. Entrez son adresse IPv4 ou IPv6, le port SSH (généralement `22`) et l’identifiant autorisé, par défaut `root`.
2. Choisissez **Clé SSH** ou **Mot de passe**. Pour une clé privée locale, saisissez sa phrase secrète si elle est chiffrée. Privilégiez une clé déjà autorisée et conservez les restrictions SSH de votre serveur.
3. Cliquez sur **Se connecter**. Au premier accès, comparez l’empreinte SHA‑256 affichée avec celle lue sur la console du serveur ou communiquée par son administrateur via un canal indépendant. Pour une clé d’hôte Ed25519, utilisez la commande ci-dessous. Adaptez le nom du fichier à l’algorithme présenté.

```sh
ssh-keygen -E sha256 -lf /etc/ssh/ssh_host_ed25519_key.pub
```

Cliquez sur **Faire confiance** uniquement en cas de correspondance exacte. Le secret SSH est demandé à chaque nouvelle connexion. DockPilot ne sauvegarde ni mot de passe, ni phrase secrète, ni copie de la clé privée.

À la connexion, DockPilot détecte l’architecture du serveur et transfère `agents/dockpilot-agent-x86_64` ou `agents/dockpilot-agent-aarch64` par SSH dans un répertoire privé `$HOME/.dockpilot-*`. Il y lance l’auxiliaire pour chaque demande. Le nettoyage est prévu à la fermeture de la session ou lorsque le serveur SSH détecte la coupure. Le suivi continu dispose de sa propre installation facultative.

## Utilisation quotidienne

- **Vue d’ensemble** rassemble les indicateurs du serveur et les conteneurs. L’inventaire s’actualise environ toutes les 15 secondes.
- **Conteneurs** s’ouvre aussi avec **Ctrl + K** et donne accès aux commandes de démarrage, d’arrêt et de redémarrage, aux journaux et aux ports publiés. Choisissez le bon protocole web pour ouvrir le service dans le navigateur.
- **Fichiers** permet de parcourir et de télécharger les fichiers d’un conteneur démarré, y compris les volumes montés. L’aperçu accepte les textes UTF‑8 jusqu’à 256 Kio. Les liens symboliques et les chemins `/proc`, `/sys` et `/dev` sont exclus. Un téléchargement est limité à 8 Gio et 15 minutes.
- **Terminal** ouvre `/bin/sh` dans le conteneur en cours d’exécution. Les commandes peuvent modifier ses fichiers et les volumes. Les images minimales sans shell ne permettent pas cette fonction ni l’exploration des fichiers. La lecture des fichiers requiert également `cat`.
- **Stockage** présente les systèmes de fichiers, les images et les volumes. Certains pilotes de stockage ne communiquent pas la taille des volumes.

Le masquage des secrets dans les journaux et les aperçus est partiel. Protégez les exports, les fichiers téléchargés et les configurations YAML. Le téléchargement conserve les octets du fichier original.

### Modifier et sauvegarder

**Sauvegardez les données persistantes avant une intervention.** Vérifiez la restauration de vos sauvegardes et prévoyez une interruption si un service doit être recréé.

Pour un conteneur autonome, vérifiez l’image, les ports, les montages, les variables et les limites de ressources. Lors de la recréation, DockPilot conserve l’ancien conteneur à l’arrêt sous un nom contenant `-backup-`. Vérifiez le nouveau service avant de retirer l’ancien. Si les deux utilisent le même volume, les écritures du nouveau service modifient aussi les données accessibles à l’ancien.

Pour un service géré par Compose, ouvrez **Projets Compose**. Choisissez un projet existant ou créez-en un. Relisez le YAML et les chemins sur le serveur, validez, puis déployez. Un fichier Compose peut lancer des conteneurs privilégiés ou monter des répertoires sensibles. Utilisez uniquement des configurations de confiance.

| Action | Conséquence |
| --- | --- |
| Arrêter un conteneur | Conserve le conteneur pour un redémarrage, sauf suppression automatique configurée dans Docker |
| Supprimer un conteneur | Perd les fichiers écrits uniquement dans sa couche locale. Les volumes restent disponibles. Compose pourra recréer un service encore déclaré dans le YAML |
| Retirer un projet | Retire les conteneurs et réseaux propres au projet et conserve les fichiers et volumes pour un redéploiement |
| Purger les volumes du projet | Après saisie du nom exact, retire le projet et tente de supprimer les volumes locaux identifiés comme lui appartenant et inutilisés. Les volumes externes, utilisés ou d’origine incertaine et les répertoires montés de l’hôte sont préservés |

**La purge est irréversible.** Vérifiez le résultat et les volumes restants dans **Stockage**. Restaurer la version précédente du YAML redéploie les services et laisse les données des volumes dans leur état actuel.

### Performances et historique

Le direct interroge le serveur environ toutes les trois secondes. Certains débits et pourcentages nécessitent deux relevés. Un tiret signale une valeur indisponible. Le disque de la vue d’ensemble correspond au système de fichiers racine `/`. Pour un conteneur, 100 % de processeur correspond à un cœur logique. Un conteneur multicœur peut dépasser 100 %.

Pour poursuivre les mesures lorsque le PC est éteint, ouvrez **Paramètres** et confirmez l’installation du collecteur. DockPilot place une copie de l’auxiliaire Rust dans `/usr/local/lib/dockpilot-monitor/` et active `dockpilot-monitor.service` et `dockpilot-monitor.timer`. Le collecteur s’exécute localement, sans secret SSH enregistré ni port réseau supplémentaire.

Les relevés par minute sont conservés sept jours, puis regroupés en moyennes horaires jusqu’à trente jours. L’historique d’un conteneur suit son identifiant et recommence lors d’une recréation. La désinstallation depuis les paramètres retire le programme du collecteur et les unités systemd. La base SQLite reste sur le serveur et sa rotation automatique s’arrête.

## Passer de DockPilot 1 à DockPilot 2

Fermez l’ancienne application et extrayez la nouvelle version dans un dossier séparé. Le PC n’a plus besoin d’Electron et le serveur peut exécuter les fonctions de DockPilot 2 sans Python. Les commandes Docker et Compose restent nécessaires.

| Emplacement | Données existantes |
| --- | --- |
| `%APPDATA%\DockPilot\servers.json` | Dernier serveur, port, utilisateur et empreintes SSH approuvées. Le format de la version 1 est repris |
| `/opt/dockpilot/projects/<projet>/compose.yaml` | Projets créés avec DockPilot. Les projets détectés ailleurs continuent à utiliser leurs propres fichiers vérifiés |
| `/opt/dockpilot/state/<projet>/` | Métadonnées dans `project.json` et dernière configuration sauvegardée dans `previous.json` lorsqu’elle existe. Protégez ce dossier, qui peut contenir des secrets |
| `/var/lib/dockpilot-monitor/history.sqlite` | Base historique compatible avec le collecteur précédent |

Pour remplacer le collecteur précédent, choisissez sa mise à jour dans **Paramètres**. Les scripts gérés par DockPilot sont remplacés par le binaire Rust et la base historique est réutilisée. En cas d’échec, vérifiez l’état du service et les fichiers avant de renouveler l’opération.

## Dépannage

**Empreinte SSH modifiée** — Gardez la connexion bloquée jusqu’à ce que vous ayez identifié la cause et vérifié la nouvelle empreinte indépendamment. Après une réinstallation confirmée du serveur, fermez DockPilot et sauvegardez `%APPDATA%\DockPilot\servers.json`. Retirez uniquement l’entrée de l’hôte concerné dans l’objet `trusted`, par exemple `[192.168.1.42]:22`. Conservez un JSON valide et les empreintes des autres serveurs. Relancez l’application et comparez à nouveau l’empreinte.

**Connexion ou transfert impossible** — Vérifiez l’adresse, le port, le VPN et les permissions Docker. Contrôlez la présence du dossier `agents` à côté de l’exécutable. Vérifiez l’espace disponible dans le dossier personnel SSH et les restrictions de montage comme `noexec`.

**Projet non modifiable** — Vérifiez les permissions et le répertoire de travail Compose. Les fichiers liés symboliquement, les chemins ambigus et les projets de plus de 16 fichiers ou 4 Mio peuvent être refusés. Rechargez le projet si ses fichiers ont changé sur le serveur.

**Coupure pendant une modification** — Reconnectez-vous et relisez l’état réel des conteneurs, des fichiers et des sauvegardes avant de répéter l’opération.

**Historique absent** — Vérifiez l’heure du serveur et le dernier relevé. La minuterie pilote une tâche ponctuelle, qui peut être inactive entre deux mesures. Consultez les journaux sur le serveur.

```sh
systemctl status dockpilot-monitor.timer dockpilot-monitor.service
journalctl -u dockpilot-monitor.service -n 50 --no-pager
```

## Développement

Le dépôt est un espace de travail Cargo en Rust 2024. Exécutez les commandes depuis sa racine avec une version stable récente de Rust et le fichier `Cargo.lock` fourni. Le paquet `dockpilot` correspond à l’application native. Le paquet `dockpilot-agent` cible Linux.

### Application Windows 11 ARM64

Installez Rust via rustup, les outils de compilation Visual Studio pour C++ ARM64 et le SDK Windows. Dans PowerShell sur le PC ARM64, lancez les tests puis le bureau en mode développement.

```powershell
rustup toolchain install stable-aarch64-pc-windows-msvc --profile minimal
cargo +stable-aarch64-pc-windows-msvc test --locked -p dockpilot
cargo +stable-aarch64-pc-windows-msvc run --locked -p dockpilot
```

La démo fonctionne directement. Pour une connexion SSH, placez les auxiliaires Linux dans `target/debug/agents/` à côté de l’exécutable de développement. Pour produire une version optimisée, utilisez la commande suivante et placez les auxiliaires dans `target/aarch64-pc-windows-msvc/release/agents/`.

```powershell
cargo +stable-aarch64-pc-windows-msvc build --locked --release -p dockpilot --target aarch64-pc-windows-msvc
```

Un bureau Linux doté des bibliothèques de développement graphiques X11 ou Wayland et d’OpenGL peut aussi lancer l’interface avec `cargo run --locked -p dockpilot`.

### Auxiliaire Linux

Utilisez une machine Linux de chaque architecture souhaitée, avec un compilateur C pour SQLite embarqué et les outils musl pour les versions statiques. Sous Ubuntu, installez notamment `build-essential` et `musl-tools`. L’auxiliaire reçoit une requête JSON sur son entrée standard, écrit le résultat sur sa sortie standard et se termine. La commande `live` ci-dessous lit les mesures de la machine locale.

```sh
cargo test --locked -p dockpilot-agent
printf '%s\n' '{"op":"live","payload":{}}' | cargo run --locked -p dockpilot-agent
arch=$(uname -m)
rustup target add "$arch-unknown-linux-musl"
cargo build --locked --release -p dockpilot-agent --target "$arch-unknown-linux-musl"
cp "target/$arch-unknown-linux-musl/release/dockpilot-agent" "dockpilot-agent-$arch"
```

Copiez `dockpilot-agent-x86_64` et `dockpilot-agent-aarch64` dans le dossier `agents` du bureau. L’argument `collect` est réservé au service systemd installé. Il écrit un relevé dans la base du serveur.

Pour les tests d’intégration Docker, utilisez un moteur Linux réservé aux essais, Compose v2 et une image locale contenant `/bin/sleep`. Les tests créent et retirent des ressources temporaires sur ce moteur.

```sh
DOCKPILOT_DOCKER_TEST_IMAGE=busybox:1.37 cargo test --locked -p dockpilot-agent docker::tests -- --ignored
DOCKPILOT_MONITOR_TEST_IMAGE=busybox:1.37 cargo test --locked -p dockpilot-agent monitor::tests -- --ignored
```

### Construire et signer avec GitHub Actions

Le [workflow Windows ARM64](.github/workflows/windows-arm64.yml) prévoit des compilations Linux x86_64 et ARM64, les tests du bureau et une ouverture réelle de sa fenêtre sur Windows ARM64, puis l’assemblage, la signature et l’attestation sur `main`. Il peut être lancé manuellement depuis **Actions** ou par les modifications prévues sur cette branche. Vérifiez chaque résultat dans le journal de l’exécution correspondante.

Pour la signature de publication, configurez les secrets GitHub Actions `WINDOWS_CERTIFICATE_BASE64` (contenu binaire du PFX encodé en Base64, avec clé privée de signature de code) et `WINDOWS_CERTIFICATE_PASSWORD` (mot de passe du PFX). Gardez ces valeurs hors du dépôt, des journaux et des artefacts. Sans PFX configuré, la signature de test est utilisée. Un PFX fourni mais invalide fait échouer la signature de publication.
