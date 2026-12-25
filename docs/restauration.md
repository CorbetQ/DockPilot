# Vérifier et restaurer les données DockPilot

La copie d’essai sert à vérifier qu’une archive contient les bonnes données et qu’elles sont lisibles. Elle ne modifie aucun volume actif et ne lance aucun conteneur. Une bascule en production exige ensuite le contrôle de l’administrateur.

## Choisir une sauvegarde

Ouvrez **Paramètres → Sauvegardes et restauration → Afficher les sauvegardes** sur le bon serveur, avec un accès d’administration. Retrouvez le projet, la date en UTC, le nom de la copie et sa taille. Le détail associe les dossiers tels que `data-001` aux conteneurs et à leurs points de montage. Au-delà des 32 premières associations, consultez le manifeste complet `data.json` côté serveur.

| Opération d’origine | Dossier local |
| --- | --- |
| Mise à jour d’un conteneur | `/opt/dockpilot/backups/update-…/` |
| Mise à jour de projet | `/opt/dockpilot/state/<projet>/update-…/` |
| Migration guidée | `/opt/dockpilot/state/<projet>/migration-…/` |

Une même source montée deux fois peut donner une seule archive. Les volumes locaux sans options et les montages directs en écriture des conteneurs existants sont couverts. Les systèmes de fichiers internes des conteneurs, bases distantes, montages en lecture seule, sockets et contenus temporaires restent hors de cette copie. Maintenez aussi un export natif pour les bases distantes et les changements de moteur.

## Vérifier et essayer une restauration

1. Sélectionnez **Vérifier les empreintes**. L’agent contrôle le manifeste, la taille et la somme SHA-256 des fichiers. Les nouvelles sauvegardes de projet incluent aussi les empreintes de `project.json`, des fichiers Compose numérotés et du fichier `.env` présent. Les anciennes archives signalées dans l’interface ne permettent pas cette vérification rétrospective de la configuration. Les sommes contrôlent une copie par rapport à son manifeste. Ne faites confiance qu’à un emplacement d’administration protégé.
2. Prévoyez au minimum la taille affichée plus 256 Mio de réserve, et une marge pour le système de fichiers. Le test écrit un nouveau dossier privé sous `/opt/dockpilot/recovery/test-…/`. Il ne remplace jamais les chemins de production.
3. Pour vérifier une donnée attendue, indiquez le chemin relatif dans la copie. Si `data-001` représente `/library`, le fichier `/library/2024/image.jpg` correspond à `data-001/2024/image.jpg`. Le contrôle vérifie que le fichier est présent, non vide et ordinaire.
4. Pour une base SQLite seulement, saisissez son chemin, par exemple `data-002/photos.sqlite`, et cochez **Vérifier l’intégrité SQLite**. L’agent ouvre la copie en lecture seule et demande `PRAGMA integrity_check(1)`. Un résultat positif confirme l’intégrité structurelle. Comparez ensuite le contenu avec une donnée métier connue.
5. Sélectionnez **Restaurer dans un dossier isolé** et confirmez. L’agent revérifie les sommes. Le contrôle automatique refuse les liens symboliques et les entrées spéciales. En cas de refus, inspectez la copie dans un environnement de test séparé. Le dossier d’essai n’applique ni les propriétaires ni les attributs de sécurité de production.
6. Notez le chemin retourné. Testez les données avec une version compatible de l’application, en dehors du service actif. Avant de retirer le dossier d’essai, assurez-vous que son chemin correspond précisément au dossier `test-…` de cette opération et qu’aucun service ne l’utilise.

Pour un contrôle manuel supplémentaire, exécutez `sha256sum --check data.sha256` depuis le répertoire de la copie. Un fichier manquant, une erreur de somme, une configuration absente ou une donnée métier inattendue doit interrompre la reprise. Ne modifiez pas le manifeste pour faire passer le contrôle.

## Exporter une copie indépendante et gérer la rétention

Montez un support chiffré et indépendant sur `/opt/dockpilot/external`. Ce répertoire doit appartenir au compte effectif d’administration, être privé avec le mode `0700` et reposer sur un système de fichiers différent de celui de `/opt/dockpilot`. N’utilisez pas de lien symbolique. Évitez un autre volume du même disque physique. Vérifiez le chiffrement, les accès et la récupération de la clé auprès du système de stockage. **DockPilot ne chiffre pas lui-même les archives**, qui peuvent contenir des identifiants en clair.

Actualisez les sauvegardes et choisissez **Exporter vers le disque externe**. Les dossiers `state` et `backups` gardent leur structure sur le support. Les empreintes de la destination sont relues avant de valider la copie. Pour simuler la perte du disque local, lancez le test directement sur l’entrée **Externe** et vérifiez une donnée connue.

Les sauvegardes restent conservées sans expiration automatique. Définissez votre fréquence de contrôle et vos durées de conservation selon la capacité disponible et la perte acceptable. Conservez plusieurs générations indépendantes, notamment avant une migration. L’inventaire interactif est limité à 512 copies. **Retirer la copie locale** exige de saisir l’identifiant exact puis de réussir une nouvelle vérification intégrale des deux exemplaires. La copie externe est conservée. Le contrôle de périphérique ne prouve ni le chiffrement ni la séparation physique des disques.

## Reprendre après un échec de mise à jour

1. Notez l’ancienne image, la nouvelle, le chemin de sauvegarde et les messages Docker. Si l’opération signale une suspension incomplète, contrôlez d’abord les deux conteneurs et leurs politiques de redémarrage. Évitez deux processus écrivant ensemble sur les mêmes volumes.
2. Dès la première demande de lancement du candidat, supposez qu’un changement de schéma est possible. Le démarrage de l’ancienne image sur les volumes modifiés peut endommager les données. Ne relancez pas aveuglément le projet Compose. Conservez une copie distincte des données actuelles avant intervention.
3. Consultez la procédure officielle de l’éditeur pour le couple de versions. Lorsque la base nécessite une version précise, démarrez uniquement une instance d’essai compatible, sur une copie de travail et sans accès aux services de production. Vérifiez la base cible, le nombre d’enregistrements, l’ouverture d’un fichier connu et le fonctionnement des dépendances.
4. Avant la bascule, arrêtez les services qui peuvent modifier les données. Rétablissez ensemble les données, les propriétaires, les permissions, la configuration, les secrets et les images compatibles selon le guide du service. L’ordre des fichiers Compose figure dans `project.json`. Le bouton **Restaurer** de l’éditeur Compose n’effectue aucune restauration de volume.
5. Vérifiez l’état Docker, l’absence de redémarrages, les journaux et une opération réelle depuis l’adresse utilisée au quotidien. Réactivez les politiques de redémarrage voulues uniquement après ces contrôles. Conservez la copie d’avant intervention jusqu’à validation de la reprise.
