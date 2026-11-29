# Dépannage

Symptôme → cause probable → action. Les messages techniques du moteur sont en anglais ; ils apparaissent dans l'état de la route et dans **Aide → Journaux récents** (*Help → Recent logs*, bouton **Charger les journaux**). Les journaux ne contiennent jamais de clé de stream : vous pouvez les partager pour obtenir de l'aide.

## Sommaire

- [Sortie refusée (codec)](#sortie-refusée-codec)
- [Avertissements des réglages OBS](#avertissements-des-réglages-obs)
- [Image figée ou corrompue après une coupe (HEVC)](#image-figée-ou-corrompue-après-une-coupe-hevc)
- [Le délai n'est pas encore prêt](#le-délai-nest-pas-encore-prêt)
- [Délai dégradé](#délai-dégradé)
- [Reconnexion](#reconnexion)
- [Reconnexion d'OBS avec un délai actif](#reconnexion-dobs-avec-un-délai-actif)
- [Couper et Panique](#couper-et-panique)
- [Ports](#ports)
- [Pare-feu](#pare-feu)
- [OBS sur un autre PC (LAN)](#obs-sur-un-autre-pc-lan)
- [Serveur Twitch](#serveur-twitch)
- [SmartScreen à l'installation](#smartscreen-à-linstallation)

## Sortie refusée (codec)

Open-Delay relaie sans transcodage : H.264/AAC classiques, et en Enhanced RTMP la vidéo H.264 (`avc1`), HEVC (`hvc1`), AV1 (`av01`), VP9 (`vp09`) et l'audio AAC, Opus, FLAC, AC-3, E-AC-3, MP3, y compris en multipiste. Un flux hors de cette liste arrête la route concernée avec un message explicite.

| Symptôme | Cause | Action |
|---|---|---|
| La route passe en **ERREUR** ; message `Only H.264 AVC or Enhanced RTMP (hvc1, av01, vp09, avc1) video is supported by this build` | Codec vidéo FLV classique autre que H.264 | Dans OBS, **Paramètres → Sortie → Encodeur vidéo** : choisissez un encodeur H.264 (voir [OBS Studio § 3](obs-studio.md#3-réglages-dencodage-recommandés)) |
| Message `Unsupported Enhanced RTMP video codec '<code>' (supported: …)` ou `Unsupported Enhanced RTMP audio codec '<code>' (supported: …)` | Codec Enhanced RTMP absent de la liste ci-dessus | Choisissez un codec de la liste |
| Message `Only AAC or Enhanced RTMP (mp4a, Opus, fLaC, ac-3, ec-3, .mp3) audio is supported by this build` | Audio FLV classique autre qu'AAC | Revenez à l'encodeur audio AAC |
| `Enhanced RTMP MPEG2-TS sequence start is not supported by this build`, `Unknown Enhanced RTMP … multitrack type …`, `Unsupported AVC packet type`, `Unsupported media message type` | Variante RTMP non prise en charge | Revenez à un réglage standard (H.264/AAC) et signalez l'encodeur utilisé |
| `Malformed RTMP aggregate message`, `Media packet exceeds the bounded packet budget` ou `RTMP aggregate message carries more than 1024 sub-messages` | Message agrégé invalide, de plus de 8 Mio ou de plus de 1024 sous-messages | Vérifiez l'encodeur ; baissez le débit |
| `Too many media tracks: at most 16 audio and 16 video tracks per route` ou `Codec context budget exceeded: …` | Plus de 16 pistes d'un même type, ou plus de 8 Mio de configurations codec retenues | Réduisez le nombre de pistes |
| Message `Multiple message streams per route are unsupported` | Plusieurs flux envoyés vers la même route | Une sortie OBS par route |

Qu'Open-Delay accepte un codec ne veut pas dire que la plateforme l'accepte : par exemple Twitch n'accepte que H.264 hors Enhanced Broadcasting. Le badge **Réglages OBS** le signale (voir ci-dessous).

## Avertissements des réglages OBS

Un badge **Réglages OBS** (*OBS settings*) sur la carte d'une destination signale un réglage d'encodeur mesuré en direct sur le flux reçu. Survolez-le ou cliquez dessus pour voir le détail et le réglage OBS à changer. Ces avertissements n'agissent jamais sur le délai ni sur les commandes, et disparaissent à la déconnexion de la route. Niveaux : **Info**, **Attention** (la plateforme peut dégrader ou ignorer le réglage), **Refus probable**.

| Avertissement | Cause | Action dans OBS |
|---|---|---|
| Images clés toutes les N s, ou irrégulières | Intervalle d'images clés au-delà de la recommandation de la plateforme (2 s ; refus probable au-delà de 4 s) ou irrégulier ; pour un serveur personnalisé, info au-delà de 4 s | **Paramètres → Sortie → Intervalle d'images clés = 2** |
| Images-B détectées | B-frames envoyées vers Kick, qui demande un réglage faible latence | **Images-B = 0** (x264 : `bframes=0` dans les options x264) |
| Codec vidéo ou audio non accepté par la plateforme | Codec absent de la liste de la plateforme (par exemple HEVC vers Twitch hors Enhanced Broadcasting). Non vérifié en session multipiste vers Twitch uniquement (Enhanced Broadcasting, réglages négociés avec la plateforme ; idem pour la ligne suivante) : vérifié en multipiste vers toute autre plateforme | Encodeur vidéo H.264, audio AAC |
| Résolution, i/s ou débit au-delà de la limite | Dépassement de la limite publiée par la plateforme | Baissez la résolution, les i/s ou le débit |
| Pic de débit mesuré | Débit mesuré sur 5 s supérieur à 1,5 × le débit annoncé | Contrôle du débit **CBR** |
| Audio échantillonné à N Hz | Fréquence hors 44,1/48 kHz | **Paramètres → Audio → Fréquence d'échantillonnage = 48 kHz** |
| Métadonnées de l'encodeur illisibles : diagnostics de débit indisponibles (Info) | Message `onMetaData` de l'encodeur indécodable : débit annoncé, résolution et i/s inconnus. Le flux est relayé normalement et le débit mesuré reste vérifié | Aucune action nécessaire avec OBS (il envoie des métadonnées valides) ; avec un autre encodeur, vérifiez qu'il envoie `onMetaData` |

Les limites par plateforme sont une table datée du 26/11/2026 dans le moteur ; le plafond Twitch de 7 500 kb/s reste à confirmer. Une plateforme peut avoir changé ses règles depuis.

## Image figée ou corrompue après une coupe (HEVC)

| Symptôme | Cause | Action |
|---|---|---|
| Avec un encodeur HEVC, quelques images illisibles ou figées juste après l'activation du délai, un retour au direct, un **Couper** ou une reconnexion | GOP ouvert : la reprise se fait sur une image clé CRA dont les images RASL qui suivent dépendent d'images coupées. Limite connue, non corrigée | Utilisez H.264, ou un encodeur HEVC réglé en GOP fermé (images clés IDR) |

## Le délai n'est pas encore prêt

| Symptôme | Cause | Action |
|---|---|---|
| **PRÉPARATION** (*PREPARING*) persiste ; la consigne est affichée mais le **DÉLAI EFFECTIF** reste inférieur | Le moteur n'a pas encore reçu assez de média pour la durée demandée | Attendez la fin de la barre **Progression de la préparation**. Pour rester en direct : **Annuler et rester en direct** |
| Rien ne se passe | Aucune route connectée ou route exclue du groupe | Vérifiez que la sortie OBS est démarrée et que la route est incluse dans les commandes du groupe (**Inclure dans les commandes du groupe**) |

## Délai dégradé

| Symptôme | Cause | Action |
|---|---|---|
| Statut **DÉGRADÉ** (*DEGRADED*) ; message `Requested delay cannot be sustained within the shared byte budget` | Le délai demandé dépasse ce que le budget disque partagé peut conserver au débit actuel. Le délai précédent est conservé, jamais remplacé en silence par le direct | Demandez un délai plus court, baissez le débit OBS, ou augmentez **Paramètres → Préparation et stockage → Budget disque global** (modifiable hors streaming, redémarrage du moteur requis) |
| Message `Insufficient retained history to sustain the active delay` ; la sortie s'arrête | L'historique conservé ne couvre plus le délai actif | Même action. La sortie s'arrête volontairement avec une erreur : aucun retour silencieux au direct |
| Message `History storage failed or capacity is insufficient` | Écriture impossible dans `%LOCALAPPDATA%/Open-Delay/` ou espace disque insuffisant | Libérez de l'espace disque ; vérifiez que le dossier est accessible en écriture |

Budget disque par défaut : 2 Gio, partagé entre toutes les routes. Délai maximal : 600 s.

## Reconnexion

| Symptôme | Cause | Action |
|---|---|---|
| Statut **RECONNEXION** (*RECOVERING*) ; journal `...; reconnecting with delay protection retained` | La connexion vers la plateforme a échoué. Le moteur réessaie après 1, 2, 4, 8, 15 puis 30 s, en conservant le délai | Vérifiez votre connexion internet. Aucun geste requis si la reconnexion aboutit |
| Erreur `Retained history cannot protect the requested delay after reconnect` ou `No fresh keyframe after upstream reconnect` | Après la coupure, l'historique ne permet plus de reprendre au délai demandé | Redémarrez la sortie OBS, puis préparez à nouveau le délai |
| `Upstream connection failed`, `Upstream publication was rejected or stopped`, `TLS certificate validation or handshake failed` | Serveur de destination incorrect, clé refusée par la plateforme, ou problème `rtmps://` | Vérifiez le **Serveur de destination** dans Open-Delay et la **Clé de stream** dans OBS |
| `Publisher has been idle for 30 seconds` | OBS n'envoie plus de données | Vérifiez OBS (sortie arrêtée, plantage, réseau local) |
| `A different publisher already owns this route` | Une autre sortie (autre clé) envoie déjà vers cette route | Une seule sortie par route ; arrêtez l'autre sortie ou utilisez une autre route |
| `No fresh keyframe for live return within 15 seconds` | Retour au direct sans nouvelle image clé reçue | Réglez l'**intervalle d'images clés** d'OBS sur **2** |

## Reconnexion d'OBS avec un délai actif

Si OBS se déconnecte puis se reconnecte alors qu'un délai est actif, Open-Delay **reconstruit le délai** au lieu de repartir en direct. Pendant la reconstruction, la route affiche l'état de préparation (raison `publisher_reconnect`) et la **destination reste déconnectée** : rien n'est envoyé à la plateforme tant que l'historique de la nouvelle session ne couvre pas le délai. Avec un délai de 30 s, vos spectateurs voient donc une interruption d'au moins 30 s avant la reprise.

| Symptôme | Cause | Action |
|---|---|---|
| Après une coupure d'OBS, la plateforme ne reçoit plus rien pendant la durée du délai, puis le stream reprend en différé | Reconstruction du délai (comportement normal) | Attendez. Pour reprendre immédiatement en direct : **Revenir au direct** ou **Panique**, qui annulent la reconstruction |
| La route passe en **DÉGRADÉ** pendant la reconstruction | Le budget disque ne permet pas de conserver le délai au débit actuel | Voir [Délai dégradé](#délai-dégradé) |

## Couper et Panique

| Symptôme | Cause | Action |
|---|---|---|
| **Couper** est grisé ou refusé : « Aucun délai actif à couper » | Aucun délai effectif | Activez d'abord un délai |
| « La coupe doit rester plus courte que le délai effectif » | La durée coupée atteint le délai effectif | Réduisez la durée, ou utilisez **Panique** pour revenir au direct |
| « Bascule en cours » ou « Indisponible tant qu'une sortie est en erreur ou en reconnexion » | Une transition est en vol, ou une route reprend | Attendez la fin de la bascule ou de la reconnexion |
| Après **Couper** en mode Instant, le délai effectif a baissé | Comportement voulu : le contenu coupé n'est pas rejoué, donc le délai devient délai − durée coupée (arrondie à l'image clé suivante) | Réappliquez le délai voulu |
| Erreur `Panic: no live keyframe within N s; output stopped` ou `Dump: no keyframe to resume the delayed output within N s; output stopped` | Aucune image clé reçue dans la borne (2 × l'intervalle d'images clés, entre 2 et 10 s) | Réglez l'**intervalle d'images clés** sur **2**, puis redémarrez la sortie |

## Ports

| Symptôme | Cause | Action |
|---|---|---|
| Écran **Le moteur est injoignable.** (*The engine is unavailable.*) | Le moteur n'est pas démarré ou ses ports sont pris | **Réessayer** (*Retry*) ; sinon **Relancer avec des ports libres** (*Retry with free ports*) : deux ports libres sont attribués sans toucher aux autres applications |
| OBS n'arrive plus à se connecter après un redémarrage | Le port RTMP a changé (collision avec une autre application) | Recopiez l'adresse locale affichée par Open-Delay dans OBS (et l'adresse du dock, et l'URL d'overlay) |
| Vous avez fixé un port qui est déjà utilisé | **Port d'entrée RTMP** ou **Port API / dock / overlay** occupé | Choisissez un autre port, ou **0** pour l'attribution automatique, puis mettez à jour les URLs dans OBS. Open-Delay ne remplace jamais silencieusement un service existant |
| Le plugin Stream Deck affiche `ERR` alors que le moteur tourne | Moteur lancé avec un `--data-dir` personnalisé | Le plugin ne lit que `%LOCALAPPDATA%/Open-Delay/runtime.json` |

Open-Delay n'utilise pas de port fixe : les adresses affichées correspondent toujours aux ports réellement ouverts.

## Pare-feu

| Symptôme | Cause | Action |
|---|---|---|
| Fonctionnement sur un seul PC | L'API, le dock, l'overlay et l'entrée RTMP écoutent uniquement sur `127.0.0.1` | Aucune règle de pare-feu nécessaire |
| Un second PC (PC de stream séparé) ne parvient pas à envoyer vers Open-Delay | L'entrée réseau local est désactivée par défaut, ou le pare-feu Windows bloque le port RTMP | Activez **Configuration → OBS sur un autre PC → Autoriser l'entrée RTMP depuis le réseau local** (le moteur redémarre), autorisez Open-Delay sur les **réseaux privés** si Windows le demande. Seule l'entrée média est exposée ; le contrôle reste limité à ce PC |

## OBS sur un autre PC (LAN)

Mise en place : [OBS Studio → OBS sur un autre PC (LAN)](obs-studio.md#7-obs-sur-un-autre-pc-lan). Les adresses LAN apparaissent dans **Configuration → OBS sur un autre PC** quand l'entrée réseau local est active.

| Symptôme | Cause | Action |
|---|---|---|
| Le panneau indique **Redémarrez le moteur pour ouvrir l'entrée RTMP au réseau local** | Le réglage est enregistré mais le moteur tourne encore avec l'ancienne écoute | Redémarrez le moteur (ou l'application) |
| **Aucune adresse réseau local trouvée** | Pas d'adresse IPv4 privée (`192.168.x.x`, `10.x.x.x`, `172.16–31.x.x`) sur une carte Ethernet/Wi-Fi active ; les cartes virtuelles (WSL/Hyper-V, VirtualBox, VMware, Docker) et VPN sont ignorées | Reliez le PC au réseau local, puis **Actualiser** (*Refresh*) |
| Plusieurs adresses proposées | Plusieurs cartes réseau actives | Choisissez dans **Adresse de cet ordinateur** celle du réseau partagé avec le PC d'OBS |
| OBS distant : connexion refusée immédiatement (`NetConnection.Connect.Rejected`), journal `LAN publisher <IP> refused: missing or invalid LAN secret` | Adresse sans `~<secret>`, secret mal recopié ou secret régénéré depuis | Recopiez l'adresse LAN complète depuis la carte de la destination. Les refus répétés d'une même adresse sont regroupés : une entrée par minute au plus, avec le nombre de refus non journalisés |
| OBS distant : connexion fermée aussitôt, journal `LAN publisher <IP> refused: not a private network address` | L'OBS distant passe par une adresse non privée : Internet, VPN (Tailscale et autres CGNAT `100.64.x.x`), IPv6 | Reliez les deux PC au même réseau local (adresses `192.168.x.x`, `10.x.x.x`, `172.16–31.x.x`) |
| Connexions fermées aussitôt, journal `LAN publisher <IP> refused: too many simultaneous connections from this address` | Plus de 2 connexions en attente d'admission depuis la même adresse (OBS bloqué, ou machine qui sature l'entrée) | Une connexion par destination suffit. Si l'adresse vous est inconnue, **Régénérer le secret LAN** et vérifiez le réseau |
| OBS distant : délai dépassé, aucune entrée dans le journal | Pare-feu Windows ou réseau de type **Public** | Autorisez Open-Delay sur les **réseaux privés** et passez le réseau en **Privé** dans Windows |
| Après **Régénérer le secret LAN**, un OBS distant est déconnecté (erreur `LAN secret regenerated; reconnect with the new URL`) et ne se reconnecte plus | La régénération coupe immédiatement les OBS distants admis avec l'ancien secret, et l'ancienne adresse est refusée (OBS sur ce PC n'est pas affecté) | Copiez la nouvelle adresse LAN dans l'OBS distant |

**Sécurité.** Le flux LAN et son secret circulent en clair : à utiliser uniquement sur un réseau privé de confiance. Un OBS distant dispose de 10 s pour se connecter et publier. N'exposez jamais le port RTMP par un tunnel local (ngrok, cloudflared) ou une redirection de port : OBS en local publie sans secret, et la connexion d'un tunnel arrive en local, donc **sans secret**.

Le secret ne change qu'avec **Régénérer le secret LAN** : l'enregistrement des réglages ne le modifie pas. Pour couper un OBS distant indésirable, utilisez ce bouton.

## Serveur Twitch

Dans la fenêtre d'une destination Twitch, **Choisir un serveur Twitch** (*Choose a Twitch server*) demande la liste des serveurs à Twitch (`ingest.twitch.tv`). C'est la seule requête sortante du moteur, et elle n'a lieu que sur ce clic. Aucune clé ni donnée de compte n'est envoyée. La liste suit l'ordre proposé par Twitch pour votre connexion ; le premier est marqué **Recommandé par Twitch**. Aucune mesure de latence n'est faite par Open-Delay.

| Symptôme | Cause | Action |
|---|---|---|
| « Twitch est injoignable », « Twitch n'a pas répondu à temps » ou « Twitch a refusé la demande » | Pas d'accès internet, DNS, pare-feu, délai de 6 s dépassé ou Twitch indisponible | Réessayez ; sinon gardez le serveur prérempli `rtmps://ingest.global-contribute.live-video.net/app` |
| « La réponse de Twitch est illisible » | Réponse de Twitch illisible, vide ou de plus de 256 Kio | Gardez le serveur prérempli |
| La liste ne change pas en recliquant | Résultat gardé en mémoire 5 minutes | Normal |

## SmartScreen à l'installation

| Symptôme | Cause | Action |
|---|---|---|
| Windows affiche « Windows a protégé votre ordinateur » au lancement de l'installateur | L'installateur publié n'a pas de signature Authenticode (certificat d'éditeur) : le pipeline sait signer, mais aucun certificat n'est encore configuré | Vérifiez d'abord le fichier : comparez `Get-FileHash .\<installateur>.exe -Algorithm SHA256` avec `SHA256SUMS.txt` de la même release GitHub. Si l'empreinte correspond, cliquez sur **Informations complémentaires**, puis **Exécuter quand même** |
| Doute sur l'origine du fichier | Téléchargé ailleurs que sur les releases officielles | Ne l'exécutez pas ; téléchargez-le depuis https://github.com/Cori-bot/Open-Delay/releases/latest |

Les mises à jour installées depuis l'application (**Paramètres → Mises à jour**) sont vérifiées avec une clé publique embarquée, indépendamment de SmartScreen.

## Sources

- Messages d'erreur : `crates/service/src/engine.rs`, `crates/core/src/controller.rs`, `crates/service/src/twitch.rs` (version 0.2.x).
- Avertissements : `crates/service/src/diagnostics.rs` (`PLATFORM_LIMITS`), `ui/src/warnings.ts`.
- Interface : `ui/src/App.tsx`, `ui/src/components/CutControls.tsx`, `ui/src/components/Resources.tsx`.
- Installation et ports : `README.md`.
