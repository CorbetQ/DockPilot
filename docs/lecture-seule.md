# Observer sans laisser une session administrateur ouverte

Dans DockPilot, **Lecture** désigne un compte SSH dédié. Windows et Android ne lui transmettent aucun exécutable. Le serveur impose une commande unique à chaque canal. Cette commande appelle une version vérifiée de l’agent Rust avec l’argument fixe `--observe`. Une requête JSON ne peut pas activer les opérations d’administration. Les modes **Direct** et **Standard puis root** restent disponibles avec un autre compte pour administrer.

## Préparer le serveur Linux

Cette configuration exige OpenSSH, sudo et Docker. Elle est réservée à l’administrateur du serveur. Garder une session d’administration distincte ouverte et un moyen d’accès de secours pendant les contrôles. Les fichiers d’exemple sont dans [agent/observer](../agent/observer/).

1. Réserver un **nouveau** compte local nommé `dockpilot-view`. Vérifier qu’il n’a aucun droit Docker, aucun droit d’administration général et aucun accès direct aux données. Son shell doit permettre à OpenSSH de lancer une commande. Configurer un répertoire personnel appartenant à root sans possibilité d’écriture par le compte, sans fichiers de démarrage personnalisés. Ne réutiliser ni le compte habituel de l’administrateur ni sa clé. Ne pas encore activer de moyen de connexion.
2. Préparer une paire de clés SSH dédiée. Conserver la clé privée sur le client. Le serveur recevra seulement la clé publique, précédée de l’option OpenSSH `restrict`. Ne pas autoriser la transmission de variables d’environnement arbitraires. Vérifier également l’absence de règles concurrentes de certificats ou d’identifiants. Le compte doit permettre l’authentification par clé publique selon la politique de la distribution.
3. Choisir le binaire Linux `dockpilot-agent-x86_64` ou `dockpilot-agent-aarch64` suivant l’architecture **du serveur** dans une distribution dont les empreintes et l’attestation ont été vérifiées. Il doit prendre en charge le rôle de lecture. En cas de compilation locale sur Linux, utiliser `cargo build --locked --release -p dockpilot-agent` et le binaire `target/release/dockpilot-agent`.
4. Vérifier que les répertoires parents des fichiers ci-dessous appartiennent à root et ne sont modifiables que par lui. Si le dossier /usr/local/libexec manque, le créer sous le contrôle de root avec le mode 0755. Vérifier qu’aucun fichier préexistant ne sera remplacé. Depuis la racine du dépôt, après avoir défini `AGENT` avec le chemin du binaire vérifié, installer le lanceur et les règles avec un compte habilité.

```sh
sudo install -o root -g root -m 0755 "$AGENT" /usr/local/libexec/dockpilot-observer-agent
sudo install -o root -g root -m 0755 agent/observer/launcher /usr/local/sbin/dockpilot-observer
sudo visudo -c -f agent/observer/sudoers
sudo install -o root -g root -m 0440 agent/observer/sudoers /etc/sudoers.d/dockpilot-observer
sudo visudo -c
sudo install -o root -g root -m 0644 agent/observer/sshd.conf /etc/ssh/sshd_config.d/60-dockpilot-observer.conf
sudo /usr/sbin/sshd -t
```

5. Avant tout rechargement, contrôler `sudo -l -U dockpilot-view`. La seule autorisation sudo doit être le lanceur **sans argument**. Contrôler aussi les paramètres calculés avec `sudo /usr/sbin/sshd -T -C user=dockpilot-view,host=client,addr=192.0.2.9`, en remplaçant l’adresse par celle du client. Vérifier la commande forcée, l’authentification par clé, le chemin du fichier des clés, l’absence de terminal, de transfert et de tunnel. Refaire le contrôle pour le compte d’administration en vérifiant que ses paramètres n’ont pas changé. En cas d’écart, retirer uniquement les nouveaux fichiers et faire vérifier la politique avant de continuer.
6. Recharger le service OpenSSH avec la commande adaptée au système, par exemple `sudo systemctl reload ssh.service` sur Debian. Tester séparément l’accès d’administration avant d’ajouter la clé publique dédiée dans `/etc/ssh/dockpilot-view.keys` avec propriétaire root et mode 0644. Tester avec le profil **Lecture** et la clé privée dédiée. Si le serveur gère uniquement les sessions d’administration, choisir **Direct** ou **Standard puis root** jusqu’à cette installation.

La lecture inclut l’inventaire, les mesures, l’historique, les statistiques de stockage, les incidents publics, la détection des mises à jour et l’état du collecteur. Le contrôle des mises à jour peut interroger les registres configurés sur le serveur. Les paramètres Compose, les fichiers, les journaux de services, le terminal, les modifications et les suppressions demandent une nouvelle connexion d’administration. La surveillance Android de session exige ce compte de lecture.

## Vérifier et retirer

Depuis un appareil de recette avec l’empreinte hôte déjà vérifiée, une demande `{"op":"observerHello"}` sur l’entrée standard de la connexion SSH du compte dédié doit renvoyer le rôle `observer`, protocole 1. Une demande `{"op":"terminalOpen"}` doit être refusée. Désactiver l’accès en retirant d’abord la clé dédiée puis en fermant les sessions de ce seul compte. Retirer ensuite les seules règles et les deux exécutables créés pour ce mode. Contrôler à nouveau les configurations avec `visudo -c` et `sshd -t` avant tout rechargement. Après une évolution du protocole, l’administrateur doit mettre à jour le binaire observateur séparément.

## Administration, profils et changement d’empreinte

La session d’administration expire après 15 minutes sans interaction. Une mesure ou un message du terminal ne renouvelle pas ce délai. Les nouvelles actions sont bloquées à l’échéance. Une intervention déjà engagée peut se terminer avant la fermeture du transport. Le mode de lecture n’utilise pas ce délai.

Dans **Profils**, nommer chaque serveur et vérifier le compte et l’adresse affichés avant de confirmer une action. Les profils ne stockent aucun mot de passe ni clé privée. La biométrie Android reste liée à un seul profil chiffré. Après une réinstallation légitime, choisir **Réassocier**, comparer l’empreinte historique et saisir l’empreinte SHA‑256 de la nouvelle clé obtenue sur une console indépendante. La connexion n’enverra aucun secret si la clé présentée ne correspond pas. Après le changement, remplacer le profil biométrique concerné.

La règle SSH root habituelle est réservée aux clés. Si le serveur autorise déjà l’authentification par mot de passe, un administrateur connecté via un compte standard peut demander exceptionnellement 15 minutes d’accès depuis son adresse. L’activation exige une confirmation distincte, un minuteur systemd actif et un répertoire `/run` en mémoire. La permission s’efface à l’échéance ou au redémarrage. Cette expiration suppose un système opérationnel et une configuration que le démon peut recharger. Contrôler l’état d’OpenSSH en cas d’erreur. Retirer la règle DockPilot résiduelle dans les paramètres. Les connexions déjà établies continuent et les anciennes autorisations permanentes restent à révoquer explicitement.
