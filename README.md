# DockPilot 2.8.0 pour Windows et Android ARM64

**Nouveautés de la version 2.8.0**

L’écran de connexion propose le bouton **API** à côté des profils SSH. La consultation HTTPS est facultative et limitée à la lecture. À la première connexion API, remplacez le mot de passe provisoire du compte `admin` par un mot de passe personnel d’au moins 15 caractères. Pour l’activer depuis une session SSH administrateur, ouvrez **Paramètres → API de supervision**. Consultez le [guide d’installation](docs/installation-api.md) et le [comparatif SSH et API](docs/ssh-ou-api.md).

Les actions sensibles demandent une validation distincte dans DockPilot, notamment le déploiement, la suppression, la modification des réglages serveur, l’ouverture du terminal et le changement du mot de passe API. Prévoyez une biométrie forte sur Android 11 ou ultérieur, ou Windows Hello sur le PC. Windows peut proposer le code PIN. La validation reste locale au client. Les appareils incompatibles conservent la consultation après configuration du compte sur un appareil compatible.

Le clavier Android suit le champ actif même pendant le redimensionnement de l’écran. Un nouvel appui sur le même champ permet de le rouvrir après Retour.

Les profils SSH existants restent utilisables. Sur une installation neuve, le mode **Lecture** nécessite un [compte dédié](docs/lecture-seule.md). Pour administrer le serveur, utilisez **Direct** ou **Standard puis root**. La [veille autonome](docs/veille.md) et la [restauration d’essai](docs/restauration.md) se configurent depuis les paramètres.

DockPilot permet de surveiller et d’administrer les services Docker d’un serveur Linux depuis un PC ou un téléphone. L’application et ses auxiliaires Linux sont écrits entièrement en Rust. L’interface native utilise egui et eframe. **Démo** sur Android ou **Explorer la démo** sur PC permet de découvrir les commandes sans serveur.

| Appareil | Fichier à installer | Prérequis |
| --- | --- | --- |
| PC | `DockPilot-Windows-ARM64.zip` | Windows 11 ARM64, Direct3D 12 |
| Téléphone ou tablette | `DockPilot-Android-ARM64.apk` | Android 8 ou supérieur, `arm64-v8a`, OpenGL ES 3.0 |

Les deux distributions embarquent les auxiliaires Linux x86_64 et ARM64. L’APK utilise `NativeActivity` et cible l’API Android 35.

## Télécharger et vérifier une version

Dans [GitHub Releases](https://github.com/CorbetQ/DockPilot/releases), choisissez le tag voulu et vérifiez s’il s’agit d’une préversion. Pour suivre l’exemple de vérification ci-dessous, téléchargez dans un dossier vide le ZIP Windows, l’APK Android, `SHA256SUMS.txt` et `provenance.jsonl` de la même version.

Pour une compilation de `main`, ouvrez [GitHub Actions](https://github.com/CorbetQ/DockPilot/actions/workflows/windows-arm64.yml), connectez-vous et choisissez une exécution réussie. Vérifiez le commit et le résumé de signature. Sous **Artifacts**, téléchargez **DockPilot-distribution** et extrayez cette archive pour retrouver les quatre fichiers. Si l’artefact manque, vérifiez le journal de l’exécution et la date d’expiration.

### Vérification avec PowerShell

Installez une [version récente de GitHub CLI](https://cli.github.com/) et utilisez `gh auth login` si nécessaire. L’exemple utilise la référence de finalisation de la v2.8.0. Pour les autres versions, utilisez le workflow et la référence indiqués dans les notes de publication. Les sommes SHA-256 couvrent le ZIP et l’APK. L’attestation GitHub couvre aussi l’exécutable Windows.

```powershell
$ErrorActionPreference = 'Stop'
$ref = 'refs/heads/release/v2.8.0'
$repo = 'CorbetQ/DockPilot'
$workflow = "$repo/.github/workflows/release-v280.yml"
$zip = 'DockPilot-Windows-ARM64.zip'
$sums = @(Get-Content -LiteralPath .\SHA256SUMS.txt)
function Test-DockPilotProvenance([string]$Path) {
    gh attestation verify $Path --repo $repo --bundle .\provenance.jsonl --source-ref $ref --signer-workflow $workflow
    if ($LASTEXITCODE -ne 0) { throw "Provenance non vérifiée pour $Path" }
}
foreach ($file in @($zip, 'DockPilot-Android-ARM64.apk')) {
    $pattern = '^[0-9a-f]{64}\s+\*?' + [regex]::Escape($file) + '$'
    $line = @($sums -match $pattern)
    if ($line.Count -ne 1) { throw "Somme absente ou ambiguë pour $file" }
    $hash = (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash
    if ($hash -ne $line[0].Substring(0, 64)) { throw "Somme SHA-256 incorrecte pour $file" }
    Test-DockPilotProvenance $file
}
Expand-Archive -LiteralPath $zip -DestinationPath .\Application
$exe = ".\Application\DockPilot\DockPilot.exe"
Test-DockPilotProvenance $exe
Get-AuthenticodeSignature $exe | Format-List Status,StatusMessage,SignerCertificate,TimeStamperCertificate
```

### Installer sous Windows

L’attestation GitHub documente l’origine de la compilation. Windows évalue séparément la signature Authenticode de `DockPilot.exe` et la confiance accordée à son éditeur.

- **Signature de test** — En l’absence de certificat PFX configuré, le workflow crée un certificat auto-signé `DockPilot Test Build` et joint `SIGNATURE-TEST.txt`. Windows peut afficher un éditeur inconnu ou une chaîne non approuvée. **N’installez jamais ce certificat de test dans les autorités racines de confiance.** Réservez cette version aux essais si vous avez vérifié sa provenance.
- **Signature avec certificat PFX** — Lorsqu’un certificat de signature de code est configuré, le workflow exige une signature SHA‑256 valide et horodatée. Vérifiez que Windows affiche `Valid` et que l’éditeur correspond à celui attendu. La réputation SmartScreen reste une vérification distincte.

Si une empreinte, une signature ou la provenance est incorrecte, interrompez l’installation. Sinon, extrayez tout le ZIP Windows si vous n’avez pas utilisé les commandes précédentes. Gardez `DockPilot.exe` et le sous-dossier `agents` ensemble dans le dossier `DockPilot`, puis lancez l’exécutable.

### Installer et mettre à jour sous Android

Transférez l’APK vérifié sur l’appareil et ouvrez-le. Si Android le demande, autorisez temporairement l’installation depuis cette source, puis retirez cette autorisation. Pour installer une mise à jour par-dessus la version existante, Android exige une signature compatible.

Après la première installation signée avec la clé permanente, installez les APK suivants par-dessus la version existante. Le même identifiant `com.corbetq.dockpilot`, le même certificat de signature et un `versionCode` croissant permettent de conserver le stockage de l’application.

**Cas particulier de la v2.1.0** — L’APK publié avec cette version utilise une clé éphémère supprimée après compilation. Une nouvelle clé ne peut pas autoriser sa mise à jour sur place. La version 2.2.0 est la première à utiliser la clé permanente.

Avant la transition depuis la v2.1.0, notez l’adresse IP, le port et le compte SSH. Conservez vos identifiants séparément. Copiez les fichiers et journaux exportés hors du dossier de DockPilot, généralement `Android/data/com.corbetq.dockpilot/files/Download/`. Si Android en interdit l’accès, récupérez les originaux sur le serveur avant toute désinstallation. Vérifiez vos copies. **Désinstaller efface les données locales**, notamment le profil, le thème, les empreintes des serveurs et les exports. La sauvegarde automatique Android est désactivée. Les conteneurs, les projets et l’historique du collecteur restent sur le serveur. Lors de la reconnexion, vérifiez de nouveau l’empreinte SSH du serveur.

## Premier lancement et connexion SSH

Dans la démo, les modifications restent en mémoire et disparaissent en quittant la session. Le terminal réel et les transferts de fichiers nécessitent une connexion SSH.

### Préparer le serveur

| Fonction | Prérequis |
| --- | --- |
| Connexion SSH | Linux x86_64 ou ARM64, SSH accessible depuis l’appareil sur le réseau local ou via un VPN |
| Lecture par API | Agent de cette version, systemd et port HTTPS sur IP privée, limité par le pare-feu |
| Lecture par SSH | Compte SSH dédié, clé et [commande d’observation installée par l’administrateur](docs/lecture-seule.md) |
| Administration | Compte autorisé à gérer Docker directement ou après élévation |
| Auxiliaire temporaire | Dossier personnel du compte SSH accessible en écriture et autorisant l’exécution, shell compatible et outils usuels dont `uname`, `mktemp`, `cat`, `wc` et `chmod` |
| Conteneurs | Client Docker et Docker Engine local accessible sur `/var/run/docker.sock` |
| Projets | Module Docker Compose v2 et permissions sur les fichiers concernés et sur `/opt/dockpilot` |
| Procédures officielles | `curl`, certificats TLS et accès HTTPS sortant vers `api.github.com` |
| Sauvegardes automatiques | GNU tar avec ACL, attributs étendus et prise en charge SELinux, droits de lecture des données et accès en écriture à `/opt/dockpilot` |
| Suivi continu facultatif | Accès root, systemd et espace libre pour la base SQLite locale |

Pour contrôler les principaux prérequis, utilisez une console de confiance du serveur avec le compte d’administration.

```sh
uname -m
docker --host unix:///var/run/docker.sock version
docker compose version
```

Docker reste sur le serveur. Seul le port SSH est nécessaire à l’administration. Une interface web de service doit aussi être accessible depuis le navigateur de l’appareil. Gardez le socket Docker privé. Un accès à ce socket permet de prendre un contrôle très étendu sur le serveur.

### Choisir le mode de lecture ou un profil d’administration

Sur un appareil neuf, **Lecture** propose le compte dédié `dockpilot-view`. Suivez [le guide du mode lecture](docs/lecture-seule.md) pour préparer ce compte limité sur le serveur. Il permet de surveiller l’inventaire, les mesures, le stockage, l’historique, les incidents et les mises à jour. L’accès aux fichiers, au terminal et aux opérations d’administration exige de changer de compte. Ne donnez pas l’accès au socket Docker au compte d’observation.

Pour administrer immédiatement un serveur existant, choisissez **Direct** ou **Standard puis root**. Après 15 minutes sans interaction, l’autorisation d’administration expire et vous devez vous reconnecter. Les actualisations automatiques ne prolongent pas le délai. Une intervention déjà engagée peut se terminer avant la fermeture du transport.

Ouvrez **Profils** sur téléphone ou **Profils SSH** sur PC pour nommer ou sélectionner un serveur. Le nom, l’adresse, le port, l’utilisateur et le mode de connexion sont retenus après authentification. Vérifiez la cible dans les confirmations, notamment pour des services de même nom sur deux serveurs. Retirer un profil de cette liste conserve séparément la confiance SSH et l’éventuel coffre Android.

### Utiliser un compte standard puis passer root

Pour modifier la connexion en cours, ouvrez **Paramètres → Connexion SSH → Changer de compte SSH**. La session en cours se ferme après confirmation.

Sur l’écran de connexion, choisissez **Standard puis root** ou **Compte + root** sur un petit écran. Saisissez l’IP, l’identifiant du compte standard et son mot de passe ou sa clé SSH. Le compte cible est toujours `root`. Sur Android, le champ **Mot de passe root** apparaît directement dans le formulaire. Sur PC, saisissez-le dans la fenêtre suivante. Pour remplacer `su` par `sudo`, appuyez sur **Root via su**. DockPilot mémorise le dernier mode utilisé avec le profil.

| Choix | Identifiant et secret |
| --- | --- |
| Garder les droits du compte SSH | Le compte gère déjà Docker, ou vous vous connectez directement en tant que root. |
| Passer root avec sudo | Par défaut, DockPilot réutilise le mot de passe du compte SSH. Cochez **Mot de passe sudo distinct** si nécessaire. Avec une clé SSH, le mot de passe sudo est toujours demandé séparément. |
| sudo sans mot de passe | Le compte dispose déjà des autorisations nécessaires avec `sudo -n`. |
| Passer root avec su - root | Indiquez le mot de passe du compte root séparément. |

Après vérification de l’empreinte et authentification SSH, DockPilot demande les droits root avant d’installer son auxiliaire. L’élévation est répétée sur chaque canal de la même connexion. Le mot de passe d’élévation reste en mémoire pendant la session. En cas de refus, l’application cesse les tentatives automatiques. Corrigez la méthode ou les droits avant de vous reconnecter.

Cette option suppose un compte de confiance déjà autorisé à ouvrir un shell root, un répertoire `/root` sûr permettant l’exécution, et `/usr/bin/sudo` ou `/bin/su` selon le choix. Le mode `su` utilise un pseudo-terminal SSH. Les invites interactives supplémentaires comme un second facteur ne sont pas prises en charge pour cette étape. Ce mode de connexion ne modifie aucun réglage SSH sur le serveur.

### Déverrouiller la connexion avec l’empreinte sur Android

1. Sur Android 11 ou plus récent, configurez une empreinte ou une autre biométrie forte dans les réglages du téléphone. Dans DockPilot, cochez **Mémoriser avec mon empreinte**, puis connectez-vous.
2. Après vérification du serveur, de l’authentification et de l’accès Docker, confirmez dans la fenêtre biométrique d’Android. La connexion enregistrée comprend les identifiants SSH, la clé privée et sa phrase secrète éventuelles, la méthode d’élévation et son mot de passe si nécessaire.
3. Aux prochaines ouvertures, validez la biométrie. Si la session SSH est encore active, elle reprend. Si l’application a été fermée, DockPilot ouvre une nouvelle connexion et exige la même empreinte SSH. **Se déconnecter** termine la session. Le bouton **Se connecter par empreinte** permet de se reconnecter.

Le téléphone chiffre un seul profil en AES-256-GCM. La clé non exportable reste dans Android Keystore et chaque usage nécessite une validation biométrique forte. Android peut proposer un autre capteur fort, comme la reconnaissance faciale de classe 3. DockPilot ne reçoit aucune donnée biométrique. Sur les appareils incompatibles, la connexion manuelle reste disponible. L’ajout d’une empreinte ou la réinitialisation du verrouillage peut invalider la clé. Reconnectez-vous manuellement et cochez **Remplacer la connexion enregistrée** pour enregistrer un nouveau profil. **Oublier cette connexion** supprime le profil chiffré et sa clé, en conservant les empreintes des serveurs déjà approuvées.

### Autoriser l’accès direct de root sur le serveur

La connexion standard suivie de `su` ou `sudo` suffit pour gérer Docker. Autoriser root directement augmente l’exposition du serveur. Réservez ce réglage à une adresse IP stable et de confiance. Tout appareil partageant cette IP, notamment derrière une passerelle, pourra tenter une connexion. La règle persiste si l’adresse est réattribuée.

1. Connectez-vous en mode **Standard puis root**. Conservez un accès de secours au serveur.
2. Allez dans **Paramètres → Accès SSH de root → Vérifier l’accès root**. Vérifiez l’adresse source vue par le serveur et les méthodes permises.
3. Si l’option est disponible, choisissez **Autoriser root par clé SSH**, saisissez `root` et confirmez. Une clé autorisée doit déjà exister. Une politique qui autorise la clé seule est conservée. Testez la connexion dans une autre session avant de fermer la première.
4. Pour annuler, reconnectez-vous avec le compte standard, puis choisissez **Rétablir la règle précédente** dans le même panneau.

**Exception par mot de passe** est une action distincte. Si le mot de passe est déjà permis et valide pour root, vous pouvez demander 15 minutes en saisissant `root 15 min`. Le serveur planifie le retrait avec systemd avant d’autoriser l’exception. La permission est placée dans un fichier temporaire sur `/run` en mémoire. L’opération est refusée lorsque ces garanties sont indisponibles. L’échéance s’applique sans téléphone connecté, sous réserve du fonctionnement de systemd et du rechargement réussi d’OpenSSH. Les sessions déjà ouvertes continuent. Retirez la règle résiduelle dans DockPilot après le test. Les anciennes règles permanentes nécessitent également un retrait explicite.

DockPilot requiert OpenSSH géré par systemd, une configuration standard incluant `/etc/ssh/sshd_config.d/*.conf` et une adresse cliente identifiable. Le fichier `99-dockpilot-root.conf` géré par DockPilot vise root et l’IP de la session (/32 ou /128). DockPilot ne crée aucune clé et ne déverrouille aucun compte. Il vérifie la configuration avec `sshd -t` et `sshd -T`, recharge le service et tente de restaurer la configuration précédente en cas d’erreur. Les configurations ambiguës ou personnalisées peuvent nécessiter une intervention manuelle.

### Vérifier l’identité du serveur

1. Entrez son adresse IPv4 ou IPv6, le port SSH (généralement `22`) et l’identifiant autorisé pour le mode choisi.
2. Choisissez **Clé SSH** ou **Mot de passe**. Sous Windows, sélectionnez le fichier de clé privée. Sous Android, utilisez **Importer la clé SSH** pour sélectionner directement le document avec le système. Si vous choisissez le collage, videz le presse-papiers après utilisation et évitez les claviers synchronisés. Si la clé est chiffrée, indiquez sa phrase secrète. Conservez les restrictions SSH du serveur.
3. Sélectionnez **Se connecter**. Au premier accès, comparez l’empreinte SHA‑256 affichée avec celle lue sur la console du serveur ou communiquée par son administrateur via un canal indépendant. Pour une clé d’hôte Ed25519, utilisez la commande ci-dessous. Adaptez le nom du fichier à l’algorithme présenté.

```sh
ssh-keygen -E sha256 -lf /etc/ssh/ssh_host_ed25519_key.pub
```

Cliquez sur **Faire confiance** uniquement en cas de correspondance exacte. Sauf activation explicite de la connexion biométrique sur Android, les secrets ne sont conservés que pour la session.

En mode d’administration, DockPilot détecte l’architecture du serveur et transfère `agents/dockpilot-agent-x86_64` ou `agents/dockpilot-agent-aarch64` par SSH dans un répertoire privé `$HOME/.dockpilot-*` ou `/root/.dockpilot-*` après élévation. Il y lance l’auxiliaire pour chaque demande. Le nettoyage est prévu à la fermeture de la session ou lorsque le serveur SSH détecte la coupure. Le suivi continu dispose de sa propre installation facultative.

## Utilisation quotidienne

- **Vue d’ensemble** rassemble les indicateurs du serveur et les conteneurs. L’inventaire s’actualise environ toutes les 15 secondes.
- **Conteneurs** donne accès aux commandes de démarrage, d’arrêt et de redémarrage, aux journaux et aux ports publiés. Sous Windows, **Ctrl + K** ouvre cette vue. Choisissez le bon protocole web pour ouvrir le service dans le navigateur.
- **Fichiers** permet de parcourir et de télécharger les fichiers d’un conteneur démarré, y compris les volumes montés. L’aperçu accepte les textes UTF‑8 jusqu’à 256 Kio. Les liens symboliques et les chemins `/proc`, `/sys` et `/dev` sont exclus. Un téléchargement est limité à 8 Gio et 15 minutes.
- **Terminal** ouvre `/bin/sh` dans le conteneur en cours d’exécution. Les commandes peuvent modifier ses fichiers et les volumes. Les images minimales sans shell ne permettent pas cette fonction ni l’exploration des fichiers. La lecture des fichiers requiert également `cat`.
- **Stockage** présente les systèmes de fichiers, les images et les volumes. Certains pilotes de stockage ne communiquent pas la taille des volumes.

Sous Android, les téléchargements et exports vont dans `Android/data/com.corbetq.dockpilot/files/Download`, dossier propre à l’application. Certains gestionnaires de fichiers limitent l’accès à `Android/data`. Si le stockage externe est indisponible, DockPilot utilise son stockage interne.

Sous Android, importez la clé SSH depuis le sélecteur système. Dans **Journaux**, mettez le flux en pause, demandez les 10 000 dernières lignes ou recherchez autour d’une heure UTC à cinq minutes près. Les lignes déjà supprimées par Docker sont irrécupérables. Le filtre s’applique aux données reçues. L’annulation ignore une réponse tardive, la lecture distante peut encore se terminer. Les aperçus et les journaux proposent un export filtré. L’original requiert une confirmation avec destination. **Téléchargements locaux** dans les paramètres Android permet une suppression individuelle par nom exact.

Le masquage des secrets dans les journaux et les aperçus est partiel. Protégez les exports, les fichiers téléchargés et les configurations YAML. Le téléchargement conserve les octets du fichier original.

### Vérifier et déployer une mise à jour Docker

1. Ouvrez **Conteneurs** (onglet **Services** sur téléphone), puis **Mises à jour**. **Tout vérifier** actualise la liste. Une vérification individuelle est aussi disponible dans la fiche d’un conteneur.
2. DockPilot interroge le registre de chaque image avec `docker manifest inspect --verbose` depuis le serveur et compare l’image de la plateforme courante au **même tag**. Si la commande échoue, il essaie aussi `docker buildx imagetools inspect --raw` lorsque Buildx est installé. Dans un lot, les copies d’une même image partagent la recherche pour une plateforme donnée. Chaque déploiement vérifie de nouveau le registre. Une vérification seule ne télécharge pas les couches et ne modifie aucun tag local. Pour un registre privé, vérifiez l’authentification Docker du compte effectif, donc celle de root après élévation.
3. Vérifiez le nom du conteneur, le dépôt et les deux empreintes. Vérifiez l’espace disponible pour la sauvegarde et les éventuelles données externes, puis choisissez **Mettre à jour** et confirmez avec **Déployer**. Gardez la session ouverte. DockPilot vérifie à nouveau la cible, télécharge l’image puis remplace le conteneur sélectionné avec ses montages, ses réseaux et sa configuration. Le tag local téléchargé pourra être utilisé pour de futures créations de conteneurs.
4. Si le service fonctionnait, DockPilot vérifie sa stabilité et attend son éventuel contrôle de santé Docker pendant au maximum 75 secondes. Un conteneur initialement arrêté reste arrêté, sans test de démarrage. Contrôlez les journaux et ouvrez l’application depuis son adresse habituelle.

**Si la mise à jour individuelle échoue**, une erreur avant le lancement du candidat permet de tenter la reprise du conteneur initial. Dès la première demande de démarrage, le candidat a pu modifier la base. DockPilot ne réactive alors plus automatiquement l’ancienne image. Il demande l’arrêt du candidat, désactive les redémarrages et indique si les deux arrêts sont confirmés. Gardez les deux conteneurs et leurs journaux jusqu’au [contrôle de reprise](docs/restauration.md). Si la suspension est incomplète, vérifiez immédiatement les états sur le serveur.

**Pour cibler un projet**, ouvrez le projet Compose puis choisissez **Vérifier les images** après avoir déployé ou annulé les modifications en cours. Cette vérification porte sur les conteneurs existants du projet. Dans **Mises à jour**, recherchez un service, un projet ou une image, filtrez les résultats, arrêtez la vérification après le lot en cours ou utilisez **Réessayer les erreurs**.

**Pour mettre à jour plusieurs conteneurs**, cochez-les, puis choisissez **Revoir la sélection**. Tous les éléments cochés figurent dans la confirmation, y compris ceux masqués par le filtre. Vérifiez l’ordre, les empreintes et l’état des services. Après confirmation, DockPilot traite les éléments un par un et vérifie que le nom, l’état et l’image attendus sont toujours les mêmes. **Annuler la suite** laisse finir l’opération en cours. En cas d’échec, la série s’arrête. Les mises à jour réussies restent appliquées. Pour un projet dont les services doivent changer de version ensemble, préparez un déploiement Compose coordonné.

Une nouvelle image pour `app:2` est détectée si le tag `2` a changé. Pour passer à `app:3` dans un projet Compose, utilisez **Changer de version** ou modifiez le YAML. Les images épinglées par digest, les images locales sans provenance vérifiable et certains services liés ou orchestrés nécessitent une intervention dans le projet d’origine.

Pour un conteneur autonome, l’ancien est conservé à l’arrêt avec un suffixe `-backup-…` et le redémarrage automatique désactivé. Pour Compose, le remplacement cible uniquement le conteneur choisi, sans réappliquer le YAML. L’ancien est supprimé après succès pour éviter un doublon dans le projet. Les volumes sont réutilisés. **Le retour arrière du conteneur ne défait pas les écritures ni les migrations dans les volumes.** Les fichiers écrits hors des montages ne sont pas copiés dans la nouvelle instance.

**Déploiement d’un projet Compose.** Pour **Tout actualiser et déployer**, DockPilot prépare les images téléchargeables avant l’arrêt et contrôle leur identité avant et après le lancement. **Déployer**, **Restaurer** et **Tout actualiser et déployer** contrôlent ensuite les répliques, les redémarrages et l’état de santé déclaré. Le contrôle final dure jusqu’à 120 secondes et requiert cinq secondes de stabilité. Une tâche ponctuelle doit être identifiée par la condition Compose `service_completed_successfully` d’un service dépendant ou par le label `io.dockpilot.job=true`. Elle doit terminer avec le code zéro. Un service ordinaire qui se termine avec ce même code est signalé en échec. Sans sonde, la seule stabilité du processus ne garantit pas la disponibilité de l’application.

### Migrer un service Compose vers une version précise

1. Dans **Services → Mises à jour** (**Conteneurs** sur PC), ouvrez **Changer de version** ou **Migrer Immich**. Vous pouvez aussi ouvrir un projet sans modifications en attente et choisir **Migrer**. Sélectionnez le service dans la liste.
2. Saisissez un tag de version du même dépôt. Pour une procédure par paliers, indiquez les tags précédant la cible dans **Versions intermédiaires**, séparés par des virgules et dans l’ordre requis. Huit versions sont possibles par procédure, cible comprise.
3. Choisissez **Préparer le plan**. DockPilot vérifie les fichiers, les images du registre et les montages actuels. Pour les images reconnues, il consulte automatiquement les notes officielles de la version et les guides disponibles. Cette étape ne coupe aucun service.
4. Ouvrez les sources et les extraits liés aux contrôles. Vérifiez les prérequis, les services qui seront interrompus et l’espace disponible. Confirmez l’arrêt et saisissez le nom du projet. Gardez la session ouverte.
5. Pour chaque palier, l’agent vérifie le projet, télécharge et vérifie les images, sauvegarde les données et la configuration puis déploie les versions demandées. Après les contrôles de santé, vérifiez l’application avant de choisir **Palier suivant**. Chaque palier a son propre plan, sa confirmation et son dossier de sauvegarde. Fermer l’assistant efface la procédure en mémoire.

#### Origine des consignes

L’agent interroge `api.github.com` en HTTPS depuis le serveur avec `curl`, sans authentification. Il construit les requêtes à partir d’une liste de dépôts et du numéro de version cible. Il ignore les URL éventuelles des métadonnées Docker, n’envoie ni fichiers, ni identifiants, ni notes privées et ne suit aucune redirection. GitHub peut voir l’adresse IP publique du serveur et les ressources demandées.

Les images officielles reconnues couvrent **Immich, Nextcloud, Paperless-ngx, Vaultwarden, Home Assistant, Jellyfin, Grafana, Nginx Proxy Manager, Portainer CE, AdGuard Home, Uptime Kuma, Gitea, Traefik, Caddy, Prometheus, Navidrome, Syncthing, Actual Budget, Homepage et Pi-hole**. Le [catalogue](agent/src/docker/compose/migration/procedures.rs) précise les noms d’images et les variantes acceptées. Pour Immich, Nextcloud et Paperless-ngx, DockPilot consulte aussi les guides dédiés disponibles. Un passage d’Immich v3 à v4.0.1 inclut les notes de v4.0.0 et le guide de migration de la v4.

L’IA classe localement les extraits en français et en anglais, par similarité avec des exemples intégrés en Rust. **Aucune commande tirée des consignes n’est exécutée.** L’analyse peut manquer un prérequis. Consultez le texte original, notamment si un extrait est limité, si le dépôt ne fournit qu’un journal des changements ou si l’accès à GitHub échoue. Pour une image inconnue, DockPilot ne tente aucune recherche à partir d’un nom privé. Vous pouvez ajouter des notes personnelles facultatives sur l’appareil, dans la limite de 32 Kio et 512 lignes. Les extraits officiels disposent d’un budget distinct de 20 Kio et 320 lignes par palier.

#### Sauvegardes automatiques avant mise à jour

| Action | Périmètre et emplacement sur le serveur |
| --- | --- |
| **Migrer** | À chaque palier, configuration et données des conteneurs du projet sous `/opt/dockpilot/state/<projet>/migration-…/` |
| **Tout actualiser et déployer** | Configuration et données du projet avant les changements sous `/opt/dockpilot/state/<projet>/update-…/` |
| **Mettre à jour** un conteneur ou une sélection au même tag | Données du conteneur concerné, avant son remplacement, sous `/opt/dockpilot/backups/update-…/` si des données sont à copier |

Les sauvegardes couvrent les volumes Docker locaux sans options et les fichiers ou dossiers montés directement en écriture. L’agent utilise les montages des conteneurs existants. Pour une copie à froid, il arrête les services en marche du périmètre concerné. Sur un projet, il tient compte des dépendances Compose. Une photothèque volumineuse peut nécessiter une longue interruption. Prévoyez la place pour les archives non compressées et une réserve de 256 Mio. La durée maximale de copie et de vérification est de quatre heures. Les copies sont conservées sans expiration automatique. Contrôlez l’espace disponible et exportez les archives vers un support indépendant chiffré. Le retrait manuel d’une copie locale nécessite une copie externe vérifiée.

**Limites** — Les bases externes, les montages en lecture seule, les sockets, les données temporaires et la couche interne des conteneurs sont exclus. Prévoyez un export natif de votre base, en particulier si elle est externe ou si son moteur va changer. Pour PostgreSQL, la copie du volume à froid exige une version compatible du moteur pour la restauration. Les commandes ordinaires de modification du YAML, de déploiement, de restauration et de suppression ne déclenchent pas cette sauvegarde.

**En cas d’erreur**, un montage non pris en charge, un autre conteneur actif écrivant sur la même source, un arrêt anormal, un manque d’espace ou une erreur de copie bloque le déploiement. L’agent tente de relancer les services qu’il a arrêtés si la sauvegarde échoue. Contrôlez les journaux et l’état réel après une coupure. Une fois la migration lancée, le schéma peut avoir changé. DockPilot ne restaure jamais automatiquement une ancienne copie des données.

#### Vérifier une sauvegarde et préparer sa restauration

1. Dans **Paramètres → Sauvegardes et restauration**, choisissez **Afficher les sauvegardes** avec un compte d’administration. Repérez la date, le projet, les montages couverts et les exclusions.
2. Choisissez **Vérifier les empreintes**. Les nouvelles copies contrôlent aussi les fichiers Compose numérotés, `project.json` et le `.env` du projet lorsqu’il existe. En cas d’écart, conservez la copie pour diagnostic et cherchez une autre sauvegarde.
3. Choisissez **Restaurer dans un dossier isolé**. Pour contrôler un fichier, indiquez par exemple `data-001/photos.db`. Cochez **Vérifier l’intégrité SQLite** uniquement si ce fichier est une base SQLite. Après vérification, retirez manuellement le dossier de test indiqué sur le serveur.
4. Le [guide de restauration](docs/restauration.md) explique l’export hors hôte, la conservation et le test métier avant bascule. **Restaurer** dans l’éditeur Compose rétablit uniquement les fichiers du projet et relance les services. Cette action ne rétablit aucune donnée.

#### Compatibilité Compose

La procédure guidée exige Docker Compose v2 avec `config --hash` et `up --wait`, un conteneur actif par service ciblé, une image déclarée explicitement et une configuration conforme au déploiement. Les constructions locales, les images épinglées par empreinte, les versions partagées ambiguës ou les changements de moteur de base de données demandent une intervention séparée. Pour un tag dont la version ne peut être comparée, vérifiez l’ordre des versions vous-même. **Tout actualiser et déployer** reste une opération complète sur le projet.

#### Exemple Immich v3 vers v4

DockPilot propose la [v4.0.0](https://github.com/immich-app/immich/releases/tag/v4.0.0) et la [v4.0.1](https://github.com/immich-app/immich/releases/tag/v4.0.1), qui corrige notamment la mise à jour des plugins. Pour les images officielles, il coordonne le serveur et le service de machine learning présent dans le projet. Il conserve les variantes matérielles reconnues et adapte `IMMICH_VERSION` dans le fichier `.env` du serveur ou les tags explicites du YAML. Les autres variables du fichier `.env` restent sur le serveur. Les mises à jour individuelles des tags flottants Immich `release` et `latest` sont bloquées pour les projets Compose.

Consultez le [guide officiel Immich](https://immich.app/blog/v4-migration). Partez de la v3 et contrôlez la version active de **VectorChord (0.4 minimum)**. DockPilot bloque une version d’image explicitement incompatible, mais ne se connecte pas à PostgreSQL pour contrôler l’extension installée. Le passage à PostgreSQL 19 est facultatif et s’effectue séparément. Préparez le téléchargement des modèles ML v2, le montage conseillé sur `/cache` et les applications mobiles Immich v3 ou v4. Après le déploiement, contrôlez la réindexation, l’ouverture des photos et la recherche.

### Veille du serveur, maintenance et journal

Dans **Paramètres**, déclarez les services attendus et les sondes HTTP ou TCP. Installez séparément la veille systemd si le serveur doit émettre des alertes lorsque les clients sont fermés. Configurez un relais HTTPS et un témoin externe pour détecter les battements manquants. Consultez le [guide de veille](docs/veille.md) pour les prérequis, les tests, les règles de confidentialité et la rétention du journal.

### Notifications sur Android

En session **Lecture**, ouvrez **Paramètres** puis **Notifications Android**. Autorisez les notifications si nécessaire puis touchez **Activer la surveillance**. Une notification persistante indique que le suivi fonctionne. **Envoyer un test** permet de vérifier les autorisations. En démo, **Tester le suivi (30 s)** simule une alerte sans connexion.

Sous **Alertes et seuils**, personnalisez les catégories et les limites. Ces préférences restent sur l’appareil.

| Événement | Déclenchement par défaut |
| --- | --- |
| Service indisponible | Deux relevés consécutifs après arrêt ou disparition d’un service actif, ou si Docker le signale en échec de santé ou en boucle de redémarrage. Les conteneurs déjà arrêtés au démarrage du suivi sont ignorés. |
| Surcharge | Trois relevés consécutifs à 90 % ou plus de processeur, mémoire ou disque, ou à 80 °C si la température est disponible. L’alerte se réarme après une baisse d’au moins cinq points ou degrés sous le seuil. |
| Mises à jour | Consultation des registres au démarrage puis toutes les six heures. Alerte par nouvelle image. En administration, le résultat du déploiement se règle séparément, sur demande. Aucun déploiement automatique. |
| Connexion et rétablissement | Trois lectures incomplètes ou perte de la connexion SSH. Les notifications de retour à la normale sont désactivables. |

L’application réalise un relevé toutes les 30 secondes et peut continuer en arrière-plan avec un service Android visible. Le mode discret masque les noms par défaut. Les alertes récentes du serveur sont consultables après connexion, dans une limite de 50 événements sur sept jours. La liste est nettoyée lors des nouvelles alertes et peut être effacée. Chaque disque peut recevoir un seuil et une réserve minimale est configurable. Elles s’arrêtent avec la session SSH ou la fermeture de l’application et doivent être réactivées à la prochaine connexion. Les restrictions d’énergie et de réseau du téléphone peuvent retarder ou interrompre le suivi. Le collecteur Linux d’historique ne relaie aucune notification vers un appareil déconnecté.

### Modifier et sauvegarder

**Sauvegardez les données persistantes avant une intervention.** Vérifiez la restauration de vos sauvegardes et prévoyez une interruption si un service doit être recréé.

Pour un conteneur autonome, vérifiez l’image, les ports, les montages, les variables et les limites de ressources. Lors de la recréation, DockPilot conserve l’ancien conteneur à l’arrêt sous un nom contenant `-backup-`. Vérifiez le nouveau service avant de retirer l’ancien. Si les deux utilisent le même volume, les écritures du nouveau service modifient aussi les données accessibles à l’ancien.

Pour un service géré par Compose, ouvrez **Projets Compose**. Choisissez un projet existant ou créez-en un. Relisez le YAML et les chemins sur le serveur, validez, puis déployez. Un fichier Compose peut lancer des conteneurs privilégiés ou monter des répertoires sensibles. Utilisez uniquement des configurations de confiance.

### Comprendre et modifier un projet Compose

1. Dans **Projets Compose**, ouvrez un projet. Choisissez le fichier puis le service, ou **Projet · réglages globaux** pour les réseaux et volumes du projet. Le mode **Guidé** répertorie les paramètres déclarés dans ce fichier. Il ne lit pas le contenu des fichiers `.env` et ne reconstitue pas la configuration fusionnée.
2. Cherchez une clé technique ou un nom simple, par exemple « mot de passe de la base » pour `POSTGRES_PASSWORD`. Filtrez par catégorie, par variables ou par conseils. Sélectionnez une fiche pour lire son rôle, sa clé et sa ligne. Les valeurs d’environnement restent masquées tant que vous ne choisissez pas de les afficher.
3. Modifiez la valeur ou utilisez **+ Paramètre**, puis **Appliquer au brouillon**. L’éditeur conserve les autres lignes, les commentaires et les types YAML. **Annuler l’édition** remonte les modifications guidées en mémoire (16 étapes maximum, 4 Mo au total). Une modification manuelle en mode **Rapide** ou **YAML** efface cet historique.
4. Le mode **Rapide** propose les champs courants des fichiers simples. Pour une ancre partagée, une fusion, un bloc multiligne ou une modification ambiguë, ouvrez le **YAML**. Cette vue peut afficher des secrets. Les grands documents restent éditables en YAML, même lorsque l’index est limité.
5. Lancez **Valider** pour faire vérifier les fichiers par Docker Compose sur le serveur. Relisez le projet cible, les services concernés, les exclusions de sauvegarde et les différences masquées. Confirmez ensuite **Déployer**. L’option **Tout actualiser et déployer** de la maintenance télécharge les images du projet et applique aussi le brouillon.

L’**IA locale** utilise un catalogue en français et un petit classifieur supervisé intégré au programme Rust. Il rapproche les mots et les groupes de trois caractères des noms connus de 19 familles de paramètres. Seuls les noms des clés entrent dans le modèle. Il fonctionne hors ligne, sans compte ni téléchargement de modèle. Une **Suggestion locale** peut se tromper. Pour une clé inconnue, vérifiez la documentation de l’image. Le modèle ne modifie aucun réglage. Dans la configuration d’un conteneur autonome, ouvrez **IA locale · Comprendre les variables** pour retrouver ces explications.

| Action | Conséquence |
| --- | --- |
| Arrêter un conteneur | Conserve le conteneur pour un redémarrage. DockPilot refuse l’arrêt et la suppression si Docker est configuré pour supprimer automatiquement le conteneur |
| Supprimer un conteneur | Perd les fichiers écrits uniquement dans sa couche locale. Les volumes restent disponibles. Compose pourra recréer un service encore déclaré dans le YAML |
| Retirer un projet | Retire les conteneurs et réseaux propres au projet et conserve les fichiers et volumes pour un redéploiement |
| Purger les volumes du projet | Après saisie du nom exact, retire le projet et tente de supprimer les volumes locaux identifiés comme lui appartenant et inutilisés. Les volumes externes, utilisés ou d’origine incertaine et les répertoires montés de l’hôte sont préservés |

**La purge est irréversible.** Vérifiez le résultat et les volumes restants dans **Stockage**. Restaurer la version précédente du YAML redéploie les services et laisse les données des volumes dans leur état actuel.

### Performances et historique

Le direct interroge Linux environ toutes les trois secondes. Les mesures Docker s’adaptent à la latence et à la page affichée. La couverture, l’âge et le dernier succès complet distinguent un relevé partiel d’une absence de données. Certains débits et pourcentages nécessitent deux relevés. Un tiret signale une valeur indisponible. Vérifiez aussi les cartes des systèmes de fichiers associés aux montages, leurs capacités et leurs inodes. Pour un conteneur, 100 % de processeur correspond à un cœur logique. Un conteneur multicœur peut dépasser 100 %.

Pour poursuivre les mesures lorsque l’application est fermée, ouvrez **Paramètres** et confirmez l’installation du collecteur. DockPilot place une copie de l’auxiliaire Rust dans `/usr/local/lib/dockpilot-monitor/` et active `dockpilot-monitor.service` et `dockpilot-monitor.timer`. Le collecteur s’exécute sur le serveur, sans secret SSH enregistré ni port réseau supplémentaire.

Les relevés par minute sont conservés sept jours, puis regroupés par heure jusqu’à trente jours. Les nouveaux agrégats conservent aussi les pics et le nombre de mesures valides. Une ancienne moyenne ne permet pas de reconstituer un pic. L’historique d’un conteneur suit son identifiant et recommence lors d’une recréation. La désinstallation depuis les paramètres retire le programme du collecteur et les unités systemd. La base SQLite reste sur le serveur et sa rotation automatique s’arrête.

## Conserver ses données lors d’une mise à jour

Sous Windows, fermez l’ancienne application et extrayez la nouvelle version dans un dossier séparé. Depuis DockPilot 2, le PC peut se passer d’Electron et le serveur de Python. Les commandes Docker et Compose restent nécessaires. Sous Android, conservez la même clé de signature pour les mises à jour.

| Emplacement | Données existantes |
| --- | --- |
| `%APPDATA%\DockPilot\servers.json` sous Windows | Dernier serveur, port, utilisateur et empreintes SSH approuvées. Le format de la version 1 est repris |
| Stockage interne de DockPilot sous Android | Profil de connexion, empreintes SSH et, sur demande, identifiants chiffrés dans `ssh-v1.bin` |
| `/opt/dockpilot/projects/<projet>/compose.yaml` | Projets créés avec DockPilot. Les projets détectés ailleurs continuent à utiliser leurs propres fichiers vérifiés |
| `/opt/dockpilot/backups/` | Sauvegardes des données avant remplacement individuel |
| `/opt/dockpilot/state/<projet>/` | Sauvegardes des migrations et actualisations du projet. Métadonnées dans `project.json` et dernière configuration sauvegardée dans `previous.json` lorsqu’elle existe. Protégez ce dossier, qui peut contenir des secrets |
| `/var/lib/dockpilot-monitor/history.sqlite` | Base historique compatible avec le collecteur précédent |

Pour remplacer le collecteur précédent, choisissez sa mise à jour dans **Paramètres**. Les scripts gérés par DockPilot sont remplacés par le binaire Rust et la base historique est réutilisée. En cas d’échec, vérifiez l’état du service et les fichiers avant de renouveler l’opération.

## Dépannage

**Empreinte SSH modifiée** — Gardez la connexion bloquée jusqu’à ce que vous ayez identifié la cause. Après une réinstallation légitime, ouvrez **Profils → Réassocier** et saisissez la nouvelle empreinte SHA-256 obtenue sur une console de confiance. La nouvelle clé doit correspondre avant l’envoi des identifiants. Le remplacement de la confiance intervient après authentification et ne concerne que l’IP et le port visés. Sur Android, remplacez ensuite le profil biométrique lié à l’ancienne clé.

**Connexion ou transfert impossible** — Vérifiez l’adresse, le port, le VPN et les permissions Docker. Sous Windows, contrôlez la présence du dossier `agents` à côté de l’exécutable. Sous Android, les auxiliaires sont inclus dans l’APK. Vérifiez l’espace disponible dans le dossier personnel SSH et les restrictions de montage comme `noexec`.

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

Installez Rust via rustup, les outils de compilation Visual Studio pour C++ ARM64 et le SDK Windows. Avant toute compilation Windows, y compris les tests, préparez les deux auxiliaires Linux vérifiés dans `target/agents/` à la racine du dépôt ou indiquez leur dossier via `DOCKPILOT_AGENTS`. Le script de compilation contrôle le type ELF et l’architecture, puis lie leurs empreintes SHA-256 à l’exécutable. La session administrative contrôle les octets avant transfert. Dans PowerShell sur le PC ARM64, lancez les tests puis le bureau en mode développement.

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

Rassemblez `dockpilot-agent-x86_64` et `dockpilot-agent-aarch64` dans le dossier `agents` du bureau ou dans le répertoire indiqué par `AGENTS_DIR` pour Android. L’argument `collect` est réservé au service systemd installé. Il écrit un relevé dans la base du serveur.

Pour les tests d’intégration Docker, utilisez un moteur Linux réservé aux essais, Compose v2 et une image locale contenant `/bin/sleep`. Les tests créent et retirent des ressources temporaires sur ce moteur.

```sh
DOCKPILOT_DOCKER_TEST_IMAGE=busybox:1.37 cargo test --locked -p dockpilot-agent docker::tests -- --ignored
DOCKPILOT_MONITOR_TEST_IMAGE=busybox:1.37 cargo test --locked -p dockpilot-agent monitor::tests -- --ignored
```

### Application Android ARM64

Le paquet Rust `dockpilot-android-bridge` génère la classe de service requise par Android. D8 l’intègre au DEX et les rappels du service s’exécutent dans la bibliothèque Rust.

Sur Linux x86_64, installez un JDK, `zip`, le SDK Android avec la plateforme 35, les Build Tools 35.0.0 et le NDK 29.0.14206865. Adaptez les chemins suivants. Le dossier `AGENTS_DIR` doit contenir les deux binaires Linux avant la compilation.

```sh
export ANDROID_HOME="$HOME/Android/Sdk"
export ANDROID_NDK_HOME="$ANDROID_HOME/ndk/29.0.14206865"
export AGENTS_DIR="$PWD/target/agents"
rustup target add aarch64-linux-android
bash android/build.sh
```

Le script produit `target/android/arm64-v8a/unsigned.apk`. Signez-le avec votre magasin de clés et vérifiez le résultat avant installation. Remplacez le chemin et l’alias dans cet exemple. Laissez `apksigner` demander les mots de passe.

```sh
signer="$ANDROID_HOME/build-tools/35.0.0/apksigner"
"$signer" sign --ks "$HOME/keys/dockpilot.p12" --ks-key-alias dockpilot \
  --out DockPilot-Android-ARM64.apk target/android/arm64-v8a/unsigned.apk
"$signer" verify --verbose --print-certs DockPilot-Android-ARM64.apk
```

### Publication et signature avec GitHub Actions

Le [workflow de distribution](.github/workflows/windows-arm64.yml) compile les deux auxiliaires Linux, le programme Windows et l’APK Android. Avant la signature de distribution, il lance l’APK ARM64 sur un émulateur Android 15 avec une clé de test et conserve les captures de la connexion et de la démo dans l’artefact **android-test**. Sur `main`, une fois la signature Android configurée, la CI produit l’artefact **DockPilot-distribution** sans créer de publication. Vous pouvez aussi lancer le workflow depuis **Actions**. Un nouveau tag de version sémantique poussé déclenche une publication GitHub Releases après réussite du workflow, y compris pour les préversions. Un tag contenant `-recette.`, par exemple `v2.7.0-recette.1`, s’arrête après les contrôles sans publication. Le workflow vérifie les dépendances, la signature, l’attestation, la mise à niveau Android sur émulateur et l’ouverture du ZIP avec un profil Windows existant. Les identités de signature et le compteur Android doivent être conservés. [Le contrôle qualité](.github/workflows/quality.yml) relance aussi les tests, Clippy, le formatage et RustSec chaque semaine et sur les demandes de fusion. Par exemple, utilisez `v2.1.0` pour une version stable et `v2.1.0-rc.1` pour une préversion.

Utilisez de préférence un tag de version sémantique comme `v2.2.0`. L’exécutable Windows et l’APK reprennent alors automatiquement ce numéro. Pour les compilations hors tag, la version provient du `Cargo.toml` du dépôt. Poussez les tags un à un depuis le commit à distribuer. Un tag existant et sa publication ne doivent pas être réutilisés pour remplacer des fichiers.

#### Activer la signature Android permanente

Sur un PC Windows 11 de confiance, installez [GitHub CLI](https://cli.github.com/) et authentifiez le compte qui gère les secrets d’environnement de `CorbetQ/DockPilot`. Lancez le [script de configuration](android/Install-DockPilotSigning.ps1) depuis le dépôt vérifié.

```powershell
gh auth status --hostname github.com
.\android\Install-DockPilotSigning.ps1
```

1. Choisissez un mot de passe robuste pour votre sauvegarde. Le script génère une clé RSA de 3 072 bits et un certificat valable 40 ans. S’il trouve la sauvegarde, il la réutilise. N’exécutez qu’une instance à la fois.
2. Conservez une copie hors ligne du dossier `%LOCALAPPDATA%\DockPilot-Signing`, notamment `DockPilot-Android.p12` et son empreinte publique `DockPilot-Android.sha256`. Gardez le mot de passe séparément dans un gestionnaire de mots de passe. GitHub ne permet pas de relire la clé privée.
3. Le script transmet à GitHub CLI par son entrée standard une copie de transfert PKCS12 en Base64 sans mot de passe. Cette valeur **contient la clé privée**. Seul le secret `ANDROID_SIGNING_P12` dans l’environnement [android-signing](https://github.com/CorbetQ/DockPilot/settings/environments) doit la recevoir. La sauvegarde locale reste chiffrée avec votre mot de passe. Ne publiez ni fichier privé ni valeur de secret. Le script refuse de remplacer un secret existant. Si la CLI est indisponible, le mode manuel nécessite votre accord et un presse-papiers privé sans historique ni synchronisation.
4. Dans [Vérifier la clé Android](https://github.com/CorbetQ/DockPilot/actions/workflows/android-signing.yml), vérifiez la réussite de l’exécution **workflow_dispatch** sur `main` et comparez le SHA-256 du certificat avec votre fichier local. Ce contrôle signe un APK de test sans le publier. Si nécessaire, utilisez **Run workflow**. Le contrôle automatique d’un push peut seulement signaler une clé absente.

À chaque nouveau tag, GitHub Actions vérifie l’APK signé avec `apksigner` et compare son certificat et son numéro de version à ceux du dernier APK publié, préversions incluses. Seul le fichier de test original de la v2.1.0 est exclu de la comparaison. Une clé manquante, une configuration ambiguë, une autre signature ou un numéro de version non croissant bloquent la publication. Le test de l’émulateur conserve sa signature jetable isolée. Sans secret, les tests de `main` peuvent réussir sans produire de distribution signée.

En cas de perte du secret, restaurez le dossier de sauvegarde sur un poste de confiance avant de relancer le script. Comparez l’empreinte publique à celle de la dernière version permanente. Ne créez pas de nouvelle clé pour remplacer la précédente. Le mode historique reste compatible avec `ANDROID_KEYSTORE_BASE64`, `ANDROID_KEYSTORE_PASSWORD`, `ANDROID_KEY_ALIAS` et, si nécessaire, `ANDROID_KEY_PASSWORD`. Ne combinez pas ce mode avec `ANDROID_SIGNING_P12`.

#### Signature Windows

Dans **Settings → Secrets and variables → Actions**, `WINDOWS_CERTIFICATE_BASE64` contient le PFX de signature de code avec sa clé privée, encodé en Base64. `WINDOWS_CERTIFICATE_PASSWORD` contient son mot de passe. Avec un PFX, définir la variable Actions `WINDOWS_SIGNER_SHA256` avec les 64 chiffres hexadécimaux du SHA-256 du certificat public. Son absence ou une différence bloque la signature. Sans PFX ni empreinte attendue, le workflow crée un certificat de test Windows. Un PFX invalide bloque la signature.
