# Installer l’API de supervision de DockPilot

Cette option permet de consulter le serveur sans transmettre de mot de passe SSH au téléphone ou au PC. Elle réutilise le binaire Linux de DockPilot. Son installation est indépendante du collecteur historique et de la veille. Les deux continuent de fonctionner lorsque l’API est arrêtée.

**Le compte `admin` appartient à l’API.** Il permet de définir son mot de passe et de consulter les mesures. Il ne donne aucun compte Unix, terminal ou droit de modification Docker. Pour une opération d’administration, ouvrez une session SSH avec un compte habilité. Une session API ne se transforme jamais automatiquement en session SSH.

## Préparer l’accès

1. Choisissez une adresse fixe du LAN ou du VPN déjà attribuée au serveur. Réservez un port TCP libre entre 1024 et 65535, par exemple `192.168.1.42:9443` ou `[fd12::42]:9443`. La boucle locale convient aux tests depuis le serveur. Les adresses publiques et l’écoute sur toutes les interfaces sont refusées.
2. Limitez ce port au pare-feu aux appareils d’administration. Pour consulter depuis l’extérieur, privilégiez le VPN. Ne publiez pas le port sur Internet. L’installateur ne modifie ni le réseau ni le pare-feu.
3. Vérifiez que le serveur Linux utilise systemd, avec Docker local sur `/run/docker.sock`. L’installation utilise les outils Linux usuels, notamment GNU coreutils, `find`, `cmp`, `flock`, `getent`, `runuser`, `useradd`, `userdel` et `/usr/sbin/nologin`. Les répertoires système doivent appartenir à root et être protégés contre l’écriture des autres comptes.
4. Utilisez une session SSH dont l’empreinte a été vérifiée ou la console locale. Le premier démarrage nécessite les droits root. Gardez cette session ouverte jusqu’à la vérification de l’accès API.

## Installer et associer l’application

Dans la session SSH d’administration, ouvrez **Paramètres → API de supervision → Installer ou actualiser l’API HTTPS**. Indiquez l’IP privée et le port, choisissez **Configurer l’API**, puis confirmez. Activez **Afficher le mot de passe provisoire** et conservez-le dans un gestionnaire de mots de passe. L’écran l’efface au bout de cinq minutes. **Retenir l’adresse et l’empreinte** facilite la prochaine connexion sans enregistrer le mot de passe.

Sur le même appareil, **Quitter SSH et passer à l’API** transmet l’adresse, l’empreinte et le secret provisoire directement au formulaire. Ce raccourci ferme la session d’administration. La saisie du nouveau mot de passe reste obligatoire.

L’installation et les changements de mot de passe depuis DockPilot demandent une validation locale par biométrie forte sous Android ou Windows Hello sur PC. Windows peut proposer le code confidentiel. Le serveur ne reçoit pas la biométrie. Un autre client HTTPS possédant le mot de passe actuel peut aussi le modifier. Protégez donc ce secret même sur un appareil équipé d’un lecteur d’empreintes.

Pour installer depuis la console, exécutez la commande suivante sur le serveur avec l’agent Linux de la nouvelle version. L’exemple suppose un collecteur déjà actualisé. Contrôlez l’origine du binaire avant toute exécution avec les droits root. Un ancien collecteur peut ne pas connaître `api-install`.

```sh
sudo /usr/local/lib/dockpilot-monitor/dockpilot-agent api-install 192.168.1.42:9443
```

Sans collecteur, utilisez le chemin absolu de la copie vérifiée de l’agent correspondant à `uname -m` (`aarch64` ou `x86_64`). L’installateur place une copie autonome dans `/usr/local/lib/dockpilot-api/`.

- Le premier lancement fournit l’empreinte SHA-256 du certificat (`pin`), le compte `admin` et un mot de passe provisoire aléatoire **affiché une seule fois**. Gardez cette sortie confidentielle, y compris dans l’historique de défilement du terminal. Évitez les sessions enregistrées et les captures d’écran.
- Dans DockPilot, déconnectez la session SSH et choisissez **API** sur l’écran de connexion. Si nécessaire, renseignez l’IP et le port, puis l’empreinte obtenue par cette voie de confiance. Vérifiez les 64 chiffres hexadécimaux. Le client exige TLS 1.3 et le certificat exact du serveur.
- Saisissez le secret provisoire et choisissez un mot de passe unique. Le nouveau secret doit être différent du précédent, compter au moins 15 caractères et occuper au plus 512 octets sans caractères de contrôle. Les espaces seuls sont refusés. Choisissez **Changer et se connecter**. Aucune mesure n’est délivrée tant que ce changement n’a pas abouti.
- Consultez le tableau de bord. Pour avoir un historique, activez le collecteur séparément par SSH. Les incidents nécessitent la configuration de la veille. Les contrôles d’images privées peuvent être indisponibles, car l’observateur n’accède pas aux identifiants Docker du dossier personnel de root.

Après cinq échecs, les tentatives de connexion et de changement sont bloquées pendant 60 secondes pour le compte, toutes origines confondues. Une session expire après 15 minutes sans requête ou huit heures au total. Les relevés périodiques comptent comme activité. Changer le mot de passe ou redémarrer l’API révoque toutes les sessions. La déconnexion explicite révoque le jeton concerné lorsque le serveur reste joignable.

## Contrôler le serveur

```sh
sudo systemctl is-active dockpilot-api.service dockpilot-api-observer.socket
sudo runuser -u dockpilot-api -- /usr/local/lib/dockpilot-api/dockpilot-agent api-info
sudo sha256sum /var/lib/dockpilot-api/cert.der
sudo sha256sum --check /usr/local/lib/dockpilot-api/managed.sha256
id dockpilot-api
```

Les deux unités doivent être actives. `api-info` permet de retrouver l’empreinte publique, jamais le mot de passe. Elle doit correspondre au SHA-256 de `cert.der`. Face à une empreinte différente, interrompez la connexion et contrôlez l’identité depuis une console de confiance.

| Composant | Accès et limites |
| --- | --- |
| `dockpilot-api.service` | Le compte système `dockpilot-api` n’a ni shell interactif ni groupe supplémentaire. Ne lui accordez ni appartenance au groupe Docker ni règle sudo. |
| `/var/lib/dockpilot-api` | Répertoire privé 0700 contenant `auth.json`, `key.der` et `cert.der` en 0600. Seul le vérificateur de mot de passe salé Argon2id est conservé. Protégez toute sauvegarde de ce dossier comme une clé privée. |
| `dockpilot-api-observer.socket` | Le socket Unix `/run/dockpilot-api-observer.sock`, mode 0600, est réservé au service. Il ne doit jamais être exposé au réseau. |
| `dockpilot-api-observer@.service` | À chaque requête, systemd démarre un observateur root limité à 120 secondes. Il accepte uniquement les opérations de lecture prévues. Le socket Docker local reste une ressource privilégiée. |

L’API utilise les routes HTTPS POST `/v1/login`, `/v1/password`, `/v1/read` et `/v1/logout`. Les deux dernières demandent le jeton de session. Les lectures couvrent l’inventaire, les mesures en direct, l’historique, le stockage, les incidents, les alertes, l’état du collecteur et la vérification des mises à jour. Aucun déploiement, accès aux fichiers, lecture des journaux Docker, modification SSH ou lancement de commande n’est proposé par l’API.

## Mettre à jour, interrompre ou rétablir l’accès

Relancez `api-install` avec le nouveau binaire et l’adresse choisie. Le service redémarre brièvement. L’identité et le mot de passe sont conservés. Une installation incomplète ou des fichiers gérés modifiés entraînent un refus. En cas d’échec au redémarrage, l’installateur tente de rétablir les fichiers antérieurs. Vérifiez les unités et les journaux avant toute nouvelle tentative.

```sh
sudo journalctl -u dockpilot-api.service -u dockpilot-api-observer.socket -n 40 --no-pager
```

Pour suspendre l’API, y compris après redémarrage du serveur, utilisez la première commande. Pour la réactiver, utilisez la seconde.

```sh
sudo systemctl disable --now dockpilot-api.service dockpilot-api-observer.socket
sudo systemctl enable --now dockpilot-api-observer.socket dockpilot-api.service
```

**En cas de perte du mot de passe**, la réinstallation standard le conserve. Une réinitialisation complète depuis la console root reste possible. Elle change aussi le certificat et impose une nouvelle association de tous les appareils. Les commandes suivantes arrêtent l’API, isolent l’ancienne identité dans un dossier réservé à root et génèrent une nouvelle identité. Ne lancez cette procédure que si vous acceptez cette rotation. Si une commande échoue, vérifiez l’état avant de poursuivre.

```sh
sudo systemctl stop dockpilot-api.service dockpilot-api-observer.socket &&
  backup=$(sudo mktemp -d /var/lib/dockpilot-recovery.XXXXXXXX) &&
  sudo mv /var/lib/dockpilot-api "$backup/" &&
  sudo install -d -m 0700 -o dockpilot-api -g dockpilot-api /var/lib/dockpilot-api &&
  sudo runuser -u dockpilot-api -- /usr/local/lib/dockpilot-api/dockpilot-agent api-init &&
  sudo systemctl start dockpilot-api-observer.socket dockpilot-api.service
```

Conservez temporairement l’ancienne identité sous contrôle de root et traitez-la selon votre politique de conservation des secrets. Reprenez l’association et le changement de mot de passe depuis le début. La configuration SSH et les données Docker restent indépendantes de cette procédure.
