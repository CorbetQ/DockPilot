# Administrer DockPilot par SSH ou par API

## Décision pour un serveur domestique

**Pour voir la charge et les alertes sur un téléphone, privilégiez l’API de lecture sur un réseau privé. Pour déployer ou réparer, ouvrez une session SSH distincte, puis fermez-la.** Ce choix réduit les droits disponibles en permanence sur le téléphone. Si vous avez déjà déployé le compte SSH de lecture, il reste pertinent et évite un service réseau supplémentaire.

Exemple concret avec Immich. Une notification signale une nouvelle image. En HTTPS, vous pouvez contrôler la santé du serveur, l’espace disponible et le statut des mises à jour. Pour accéder au Compose, vérifier les sauvegardes et déployer, reconnectez-vous en SSH avec votre compte d’administration. DockPilot vérifie l’utilisateur sur l’appareil avant de lancer une modification. Reprenez ensuite la surveillance avec un accès de lecture.

## Comparer les accès

| Critère | SSH d’administration | SSH Lecture | API HTTPS de DockPilot |
| --- | --- | --- | --- |
| Mise en route | Fonctionne avec l’accès SSH existant et Docker. L’agent est envoyé pour la session. | Compte dédié, clé et commande forcée à préparer. | Agent installé comme service systemd, IP privée, port filtré et certificat à associer. |
| Identité | Clé ou mot de passe Unix. Élévation possible par sudo ou su. | Clé d’un compte sans appartenance au groupe Docker. | Compte applicatif unique admin, indépendant de Linux. Changement initial obligatoire. |
| Vérification du serveur | Empreinte de la clé SSH à vérifier la première fois puis à conserver. | Même contrôle de clé SSH. | Certificat TLS 1.3 vérifié par son empreinte SHA-256 avant transmission du mot de passe. |
| Usage courant | Inventaire, métriques, fichiers, terminal, Docker et Compose selon les droits. | Inventaire, mesures, historique, incidents, stockage et vérification des images. | Même périmètre de suivi, sans clé SSH à fournir pour chaque connexion. |
| Si un accès est volé | Les droits Docker ou root peuvent donner le contrôle de l’hôte. | La commande forcée et les droits du compte limitent l’impact si le serveur est correctement configuré. | Un jeton peut révéler l’inventaire et les mesures. Il ne permet pas de lancer de commande ni de modifier le mot de passe. |
| Coupure de l’accès | Révoquer la clé ou le compte, puis fermer aussi les sessions existantes. | Retirer seulement la clé de l’appareil concerné et fermer ses sessions. | Déconnexion par jeton. Changement du mot de passe ou redémarrage du service pour révoquer tous les jetons. |
| Maintenance et panne | OpenSSH est mature et permet de réparer une API en panne. Les privilèges demandent de la rigueur. | Pas de port supplémentaire. Maintenir les règles SSH et sudo ainsi que le binaire de lecture. | Entretenir un service, un certificat, un compte et le filtrage réseau. SSH reste le secours. |
| Plusieurs administrateurs | Un compte ou une clé par personne simplifie le retrait des droits. | Une clé par lecteur facilite la révocation. | Le compte unique limite l’attribution des actions. Évitez le partage entre administrateurs. |

## Où s’arrête chaque protection

1. **Réseau.** Utilisez un VPN pour le téléphone hors domicile. Autorisez seulement les clients nécessaires dans le pare-feu. Un port sur l’adresse du LAN reste accessible à des objets connectés du même réseau si le pare-feu le permet. Ne publiez ni Docker ni DockPilot sur Internet.
2. **Serveur.** L’API utilise le binaire du runner installé séparément. Le service réseau s’exécute sous le compte système dockpilot-api sans groupe Docker. Un socket Unix privé transmet les requêtes à un observateur root à durée limitée. Le service et l’observateur vérifient les opérations autorisées. Le processus d’observation reste sensible car il accède localement au moteur Docker.
3. **Compte.** Un secret temporaire aléatoire est présenté à l’installation. Le serveur stocke un vérificateur Argon2id salé. Cinq échecs entraînent une pause globale de 60 secondes, ce qui peut momentanément bloquer aussi le propriétaire. Un jeton en mémoire expire après 15 minutes sans requête ou huit heures au total. Les actualisations comptent comme requêtes.
4. **Appareil.** DockPilot demande une vérification par intervention. Android 11 ou plus récent utilise une biométrie forte avec Android Keystore. Windows Hello peut proposer le code PIN du PC. Une absence de méthode compatible, une annulation ou un délai dépassé bloque l’action dans DockPilot. Un terminal est autorisé à l’ouverture pour toute la session interactive. Sa fermeture est demandée quand l’application quitte le premier plan.
5. **Limite.** La vérification locale n’est pas une preuve transmise au serveur. Un client SSH extérieur reste soumis à la politique OpenSSH. Un client HTTPS connaissant le mot de passe API peut le changer. Le serveur refuse toute modification Docker par API, même à admin. Pour une authentification multifacteur imposée par le serveur, configurez-la aussi dans OpenSSH, après avoir testé la compatibilité des clients et conservé un accès de secours.

## Si le téléphone disparaît

- Depuis un appareil de confiance, redémarrez le service API pour invalider les jetons. Changez son mot de passe si le secret a pu être exposé. Contrôlez les adresses autorisées par le VPN.
- Si le téléphone contenait une clé SSH, retirez sa clé publique du compte correspondant, fermez les sessions et changez les mots de passe potentiellement compromis. Vérifiez le journal des interventions et les changements Docker.
- Une empreinte de serveur inattendue impose une vérification hors bande, depuis une console fiable. N’acceptez pas de remplacement automatique.

## Avant d’autoriser un jour les écritures par API

Une API d’administration permettrait de donner des droits très précis par action et par projet. Elle ajouterait des fonctions privilégiées à un service accessible en permanence. Avant cette extension, prévoyez des identités individuelles, des autorisations contrôlées par le serveur pour chaque ressource, une preuve non réutilisable liée à la commande et à sa cible, la révocation par appareil et un journal hors de l’hôte. L’ouverture d’une route donnant accès au shell ou au socket Docker annulerait l’essentiel du cloisonnement recherché.

## Repères

- [Installation et récupération de l’accès API](installation-api.md) et [configuration SSH de lecture](lecture-seule.md)
- [OpenSSH, commandes forcées et règles d’accès](https://man.openbsd.org/sshd_config)
- [Docker, sécurité du démon et surface d’attaque](https://docs.docker.com/engine/security/)
- [Android, authentification biométrique et clés protégées](https://developer.android.com/identity/sign-in/biometric-auth)
- [Microsoft, UserConsentVerifier](https://learn.microsoft.com/uwp/api/windows.security.credentials.ui.userconsentverifier)
- [OWASP, stockage des mots de passe](https://cheatsheetseries.owasp.org/cheatsheets/Password_Storage_Cheat_Sheet.html)
