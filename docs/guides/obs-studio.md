# OBS Studio

Relier une sortie OBS Studio à Open-Delay, régler l'encodage, puis ajouter le dock et l'overlay.

Libellés OBS relevés dans les traductions officielles d'OBS Studio 31.1 (français / anglais). Ils peuvent différer légèrement dans d'autres versions.

## 1. Préparer la destination dans Open-Delay

1. Ouvrez Open-Delay. Au premier lancement, **Configurer mon stream** (*Set up my stream*) ouvre l'assistant ; sinon, page **Configuration** (*Setup*) → **Ouvrir l'assistant** (*Open setup assistant*).
2. Étape **Logiciel** (*Software*) : choisissez **OBS Studio**.
3. Étape **Destination** (*Output*) : choisissez la **Plateforme** (*Platform*) et vérifiez le **Serveur** (*Server*).
   - Twitch et YouTube ont un serveur prérempli en RTMPS (`rtmps://ingest.global-contribute.live-video.net/app`, `rtmps://a.rtmps.youtube.com:443/live2`). Pour Twitch, **Choisir un serveur Twitch** propose la liste des serveurs d'ingest dans l'ordre que Twitch recommande pour votre connexion (requête faite uniquement sur ce clic).
   - Une adresse `rtmp://` (sans « s ») est acceptée mais signalée : la clé de stream circule alors en clair.
   - Pour les autres, collez l'adresse du serveur fournie par la plateforme. Elle doit commencer par `rtmp://` ou `rtmps://`, **sans identifiants ni clé de stream**.
4. Étape **Relier votre sortie** (*Connect your output*) : copiez l'adresse locale affichée, de la forme `rtmp://127.0.0.1:<port>/<chemin>` (par exemple `.../twitch`).

Le port est attribué automatiquement au premier lancement puis réutilisé. S'il change, Open-Delay affiche la nouvelle adresse : recopiez-la dans OBS.

## 2. Configurer la sortie dans OBS

**Fichier → Paramètres → Stream (flux)** (*File → Settings → Stream*) :

| Champ OBS (FR / EN) | Valeur |
|---|---|
| **Service** | **Personnalisé...** (*Custom...*) |
| **Serveur** (*Server*) | l'adresse locale copiée depuis Open-Delay |
| **Clé de stream** (*Stream Key*) | votre clé habituelle de la plateforme (inchangée) |
| **Utiliser l'authentification** (*Use authentication*) | désactivé |

Open-Delay relaie l'Enhanced RTMP (HEVC, AV1, VP9, audio Opus, FLAC, AC-3, E-AC-3, MP3) et le multipiste, y compris la disposition de Twitch Enhanced Broadcasting (option **Vidéo multipiste**, *Multitrack Video*). Ces chemins sont vérifiés sur un banc FFmpeg synthétique, **pas encore avec un vrai OBS en Enhanced Broadcasting** : testez avant un stream public. Sur la vidéo multipiste, les pistes supplémentaires ne sont vérifiées de bout en bout que jusqu'à la première coupe (activation du délai, retour au direct, **Couper**).

Dans **Paramètres → Avancé** (*Settings → Advanced*), laissez **Retard du stream** (*Stream Delay*) désactivé : c'est Open-Delay qui gère le délai.

## 3. Réglages d'encodage recommandés

**Paramètres → Sortie** (*Settings → Output*), **Mode de Sortie** (*Output Mode*) : **Avancé** (*Advanced*), onglet **Streaming**.

| Réglage OBS (FR / EN) | Recommandation | Pourquoi |
|---|---|---|
| **Encodeur vidéo** (*Video Encoder*) | un encodeur **H.264** : x264, NVIDIA NVENC H.264, AMD H.264 ou QuickSync H.264 ; HEVC ou AV1 seulement si la plateforme l'accepte (tableau ci-dessous) | Open-Delay ne transcode pas : la plateforme reçoit le codec d'OBS |
| Encodeur audio | **AAC** (par défaut) | Seul codec audio accepté par toutes les plateformes du tableau |
| **Contrôle du débit** / **Contrôle du taux** (*Rate Control*) | **CBR** | Débit régulier ; un pic au-delà de 1,5 × le débit annoncé est signalé |
| **Débit** (*Bitrate*) | sous la limite de votre plateforme (tableau ci-dessous) | Le débit envoyé est celui d'OBS |
| **Intervalle d'images clés** (*Keyframe Interval*, en secondes, 0 = auto) | **2** | Les bascules (activation du délai, retour au direct, **Couper**, **Panique**) se font sur une image clé. Au-delà de 2 s, avertissement ; au-delà de 4 s, refus probable par la plateforme |
| **Profil** (*Profile*) | **high** (ou **main**) | Profils H.264 standard |
| **Images-B** / **B-frames** (*B-Frames*, NVENC ; *Max B-frames*, AMD) | valeur par défaut ; **0** pour Kick | Les B-frames sont prises en charge (horodatages préservés au retour au direct). Kick demande un réglage faible latence : un avertissement **Info** s'affiche si des B-frames lui sont envoyées |

Avec x264, il n'y a pas de champ B-frames dédié : pour envoyer sans B-frames, ajoutez `bframes=0` dans **Options x264 (séparées par un espace)** (*x264 Options*).

En HEVC, préférez un encodeur à **GOP fermé** (images clés IDR) : avec un GOP ouvert (images clés CRA), quelques images suivant une coupe ne sont pas décodables (limite connue, voir [Dépannage](depannage.md#image-figée-ou-corrompue-après-une-coupe-hevc)).

En **Mode de Sortie Simple**, choisissez un encodeur H.264 (par exemple **Logiciel (x264)**) ; l'intervalle d'images clés n'y est pas réglable directement, d'où la recommandation du mode Avancé.

### Limites par plateforme

Open-Delay compare en direct le flux reçu à ce tableau et affiche un badge **Réglages OBS** sur la destination en cas d'écart (voir [Dépannage](depannage.md#avertissements-des-réglages-obs)). Valeurs relevées le 26/11/2026 dans `crates/service/src/diagnostics.rs` (`PLATFORM_LIMITS`, sources citées dans le code) ; une plateforme peut les avoir changées depuis.

| Plateforme | Vidéo (une seule piste) | Audio | Résolution max | i/s max | Débit vidéo max | Images clés |
|---|---|---|---|---|---|---|
| Twitch | H.264 | AAC | 1920×1080 | 60 | 7 500 kb/s (à confirmer) | 2 s recommandé, 4 s max |
| YouTube | H.264, HEVC, AV1 | AAC, MP3 | 3840×2160 | 60 | 51 000 kb/s | 2 s recommandé, 4 s max |
| Kick | H.264, sans B-frames conseillé | AAC | 1920×1080 | 60 | 8 000 kb/s | 2 s recommandé, 4 s max |
| TikTok (liste non officielle : avertissements seulement) | H.264 | AAC | 1920×1080 | 60 | — | 2 s recommandé, 4 s max |
| Restream | H.264 | AAC | 3840×2160 | 60 | 15 000 kb/s | 2 s recommandé, 4 s max |
| Serveur personnalisé | aucune limite de plateforme | — | — | — | — | info au-delà de 4 s |

Fréquence audio : 44,1 ou 48 kHz pour toutes. Twitch n'accepte HEVC qu'en Enhanced Broadcasting (multipiste) ; en session multipiste, Open-Delay ne vérifie pas les codecs, négociés entre OBS et la plateforme.

## 4. Démarrer et préparer le délai

1. Cliquez sur **Commencer le streaming** (*Start Streaming*) dans OBS.
2. Dans la régie Open-Delay (**Tableau de bord**, *Dashboard*), la route passe à l'état connecté ; l'assistant affiche **Signal reçu** (*Signal received*).
3. Choisissez le **Mode de délai** (*Delay mode*) : **Instant** (historique préparé, replay immédiat) ou **Overlay** (le direct continue pendant la construction).
4. Choisissez un préréglage (**COURT** 15 s, **MOYEN** 30 s, **LONG** 60 s) ou un **Délai personnalisé en secondes**, puis **Préparer puis activer** (*Prepare & enable*) ou **Appliquer le délai** (*Apply delay*).
5. Vérifiez le **DÉLAI EFFECTIF** (*EFFECTIVE DELAY*). La consigne seule ne garantit pas que le délai est actif.

Pour revenir au direct : le bouton vert **Revenir au direct** (*Go live*), dans la rangée de **Couper** et **Panique**, ou un délai personnalisé de 0 s. Cela annule aussi une préparation en cours. **Revenir au direct** continue le différé jusqu'à la prochaine image clé du direct ; **Panique** (*Panic*) revient au direct sans plus rien émettre du différé (la sortie est gelée jusqu'à cette image clé). **Couper** (*Cut*) retire les N prochaines secondes du différé sans revenir au direct. Ces deux boutons demandent une confirmation (second clic).

Si OBS se déconnecte puis se reconnecte avec un délai actif, le délai est reconstruit : la plateforme ne reçoit rien tant que l'historique ne couvre pas le délai (voir [Dépannage](depannage.md#reconnexion-dobs-avec-un-délai-actif)).

Plusieurs destinations : chaque route exige sa propre sortie OBS (par exemple avec Aitum Multistream). Open-Delay ne duplique pas une entrée.

## 5. Dock navigateur (facultatif)

1. Dans Open-Delay, page **Configuration** → panneau **Dock OBS** (*OBS dock*) : copiez l'adresse `http://127.0.0.1:<port>/dock`.
2. Dans OBS : **Docks → Docks Internet personnalisés...** (*Docks → Custom Browser Docks*).
3. **Nom du dock** (*Dock Name*) : `Open-Delay` ; URL : l'adresse copiée. Validez avec **Appliquer** (*Apply*).

Le dock est une vue compacte, utilisable dès 260 × 200 px : état et délai effectif en grand, préréglages 15 / 30 / 60 s, **Direct**, **Couper** et **Panique** (deux clics pour confirmer, comme dans la régie), et le mode Instant / Overlay quand la hauteur le permet. Pendant le stream, changer de mode demande aussi deux clics : toutes les sorties connectées, même hors groupe, repassent en direct. Les raccourcis Couper et Panique arment le bouton ; un second appui confirme. L'icône en haut à droite ramène la fenêtre Open-Delay au premier plan, sur le tableau de bord ; si le moteur tourne sans l'application de bureau, elle ouvre l'interface complète dans un nouvel onglet. Quand au moins deux sorties sont activées et que le dock fait au moins 400 px de haut, il liste aussi chaque sortie avec son état et son délai effectif.

Un dock créé avant la 0.3.0 pointe vers `/?page=dashboard` : remplacez son URL par l'adresse `/dock`.

Les raccourcis clavier du dock ne fonctionnent que lorsque le dock a le focus. Les raccourcis globaux exigent l'application de bureau (**Paramètres → Raccourcis**).

## 6. Source overlay (facultatif)

L'overlay informe votre public de l'état du délai. Il n'est pas ajouté automatiquement à OBS.

1. Dans Open-Delay, page **Overlay** → **Connexion à OBS** (*Connect to OBS*) : **Copier l'URL** (*Copy URL*). L'URL se termine par `/overlay?managed=true`.
2. Dans OBS : **Sources → + → Navigateur web** (*Browser*).
3. Collez l'URL ; **Largeur** (*Width*) **1920**, **Hauteur** (*Height*) **1080**.
4. Dans Open-Delay, **Appliquer à la source** (*Apply to source*), puis **Tester dans OBS** (*Test in OBS*) : **Test direct**, **Test préparation**, **Test délai**.

Attention : les tests sont visibles dans la source liée, y compris à l'antenne. « Source active récemment » indique seulement qu'une source Navigateur lit le moteur, pas qu'OBS diffuse la scène.

L'étape overlay est facultative en mode Instant.

## 7. OBS sur un autre PC (LAN)

Pour un PC de stream séparé (OBS sur le PC A, Open-Delay sur le PC B, même réseau local) :

1. Sur le PC d'Open-Delay : **Configuration** (*Setup*) → onglet **OBS sur un autre PC** (*OBS on another PC*) → activez **Autoriser l'entrée RTMP depuis le réseau local** (*Allow RTMP input from the local network*). Le réglage est enregistré aussitôt et l'application de bureau redémarre le moteur (hors stream uniquement). Seule l'entrée média est ouverte au réseau ; le contrôle, le dock et l'overlay restent limités à ce PC.
2. Dans le même onglet, le panneau **OBS sur un autre PC (réseau local)** affiche l'adresse IP de ce PC. Si plusieurs réseaux sont détectés, choisissez celui que partage le PC d'OBS.
3. À côté, **Adresses LAN des destinations** donne, pour chaque destination, une adresse de la forme `rtmp://<IP>:<port>/<chemin>~<secret>`. Copiez-la.
4. Dans l'OBS de l'autre PC : **Serveur** (*Server*) = cette adresse LAN ; **Clé de stream** (*Stream Key*) = votre clé habituelle, inchangée.
5. Si Windows demande l'autorisation pour Open-Delay, autorisez-le sur les **réseaux privés** uniquement, et vérifiez que le réseau est de type **Privé** dans Windows.

La partie après `~` est un secret propre à ce PC : sans lui, une connexion venue du réseau est refusée. **Régénérer le secret LAN** (*Regenerate the LAN secret*) en crée un nouveau après confirmation : les OBS connectés depuis un autre PC sont déconnectés immédiatement et devront utiliser la nouvelle adresse. OBS sur le même PC qu'Open-Delay garde l'adresse `rtmp://127.0.0.1:...` sans secret.

> **Réseau de confiance uniquement.** Le flux LAN et son secret circulent **en clair** (RTMP n'est pas chiffré) : une machine du même réseau peut les lire et réutiliser le secret. Utilisez l'entrée LAN uniquement sur un réseau privé de confiance (pas un Wi-Fi public, d'hôtel ou d'événement). Open-Delay refuse d'office les connexions venues d'une adresse non privée (Internet, VPN de type CGNAT `100.64.x.x`).
>
> **Pas de tunnel.** OBS sur le même PC publie sans secret. Ne redirigez jamais le port RTMP par un tunnel local (ngrok, cloudflared) ni par une redirection de port de la box : la connexion du tunnel arrive en local et serait admise **sans secret**, ce qui ouvre votre entrée à Internet.

Si aucune adresse n'est affichée, le PC n'a pas d'adresse IPv4 privée sur une carte Ethernet ou Wi-Fi active (les adaptateurs virtuels WSL/Hyper-V, VirtualBox, VMware ou Docker sont ignorés) : voir [Dépannage → Pare-feu](depannage.md#pare-feu).

## Sources

- Traductions officielles d'OBS Studio 31.1 : `UI/data/locale/{en-US,fr-FR}.ini`, `plugins/obs-x264` et `plugins/obs-nvenc` (dépôt `obsproject/obs-studio`, tag `31.1.2`) ; `data/locale` du dépôt `obsproject/obs-browser`.
- Interface Open-Delay : `ui/src/App.tsx`, `ui/src/components/OverlayEditor.tsx`, `ui/src/components/LanAccess.tsx`, `ui/src/types.ts` (serveurs préremplis), `ui/src/warnings.ts`.
- Limites par plateforme : `crates/service/src/diagnostics.rs`.
