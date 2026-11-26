# OBS Studio

Relier une sortie OBS Studio à Open-Delay, régler l'encodage, puis ajouter le dock et l'overlay.

Libellés OBS relevés dans les traductions officielles d'OBS Studio 31.1 (français / anglais). Ils peuvent différer légèrement dans d'autres versions.

## 1. Préparer la destination dans Open-Delay

1. Ouvrez Open-Delay. Au premier lancement, **Configurer mon stream** (*Set up my stream*) ouvre l'assistant ; sinon, page **Configuration** (*Setup*) → **Ouvrir l'assistant** (*Open setup assistant*).
2. Étape **Logiciel** (*Software*) : choisissez **OBS Studio**.
3. Étape **Destination** (*Output*) : choisissez la **Plateforme** (*Platform*) et vérifiez le **Serveur** (*Server*).
   - Twitch et YouTube ont un serveur prérempli (`rtmp://live.twitch.tv/app`, `rtmp://a.rtmp.youtube.com/live2`).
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

Si l'option **Vidéo multipiste** (*Multitrack Video*) est proposée, laissez-la désactivée : Open-Delay 0.2 n'accepte pas l'Enhanced RTMP ni la vidéo multipiste.

Dans **Paramètres → Avancé** (*Settings → Advanced*), laissez **Retard du stream** (*Stream Delay*) désactivé : c'est Open-Delay qui gère le délai.

## 3. Réglages d'encodage recommandés

**Paramètres → Sortie** (*Settings → Output*), **Mode de Sortie** (*Output Mode*) : **Avancé** (*Advanced*), onglet **Streaming**.

| Réglage OBS (FR / EN) | Recommandation | Pourquoi |
|---|---|---|
| **Encodeur vidéo** (*Video Encoder*) | un encodeur **H.264** : x264, NVIDIA NVENC H.264, AMD H.264 ou QuickSync H.264 | Open-Delay 0.2 refuse HEVC et AV1 (voir [Dépannage](depannage.md#sortie-refusée-codec)) |
| Encodeur audio | **AAC** (par défaut) | Seul l'AAC est accepté |
| **Contrôle du débit** / **Contrôle du taux** (*Rate Control*) | **CBR** | Débit régulier, recommandé par les plateformes |
| **Débit** (*Bitrate*) | selon votre plateforme et votre connexion | Open-Delay ne transcode pas : le débit envoyé est celui d'OBS |
| **Intervalle d'images clés** (*Keyframe Interval*, en secondes, 0 = auto) | **2** | Les bascules (activation du délai, retour au direct) se font sur une image clé |
| **Profil** (*Profile*) | **high** (ou **main**) | Profils H.264 standard |
| **Images-B** / **B-frames** (*B-Frames*, NVENC ; *Max B-frames*, AMD) | valeur par défaut ; **0** si une bascule pose problème | Recommandation de l'écran **Aide** d'Open-Delay |

Avec x264, il n'y a pas de champ B-frames dédié : pour tester sans B-frames, ajoutez `bframes=0` dans **Options x264 (séparées par un espace)** (*x264 Options*).

En **Mode de Sortie Simple**, choisissez un encodeur H.264 (par exemple **Logiciel (x264)**) ; l'intervalle d'images clés n'y est pas réglable directement, d'où la recommandation du mode Avancé.

## 4. Démarrer et préparer le délai

1. Cliquez sur **Commencer le streaming** (*Start Streaming*) dans OBS.
2. Dans la régie Open-Delay (**Tableau de bord**, *Dashboard*), la route passe à l'état connecté ; l'assistant affiche **Signal reçu** (*Signal received*).
3. Choisissez le **Mode de délai** (*Delay mode*) : **Instant** (historique préparé, replay immédiat) ou **Overlay** (le direct continue pendant la construction).
4. Choisissez un preset (**DIRECT** 0 s, **COURT**, **MOYEN**, **LONG**) ou un **Délai personnalisé en secondes**, puis **Préparer puis activer** (*Prepare & enable*) ou **Appliquer le délai** (*Apply delay*).
5. Vérifiez le **DÉLAI EFFECTIF** (*EFFECTIVE DELAY*). La consigne seule ne garantit pas que le délai est actif.

Pour revenir au direct : preset **0 s** ou **Revenir au direct** (*Go live*). Cela annule aussi une préparation en cours.

Plusieurs destinations : chaque route exige sa propre sortie OBS (par exemple avec Aitum Multistream). Open-Delay ne duplique pas une entrée.

## 5. Dock navigateur (facultatif)

1. Dans Open-Delay, page **Configuration** → panneau **Dock OBS** (*OBS dock*) : copiez l'adresse `http://127.0.0.1:<port>/?page=dashboard`.
2. Dans OBS : **Docks → Docks Internet personnalisés...** (*Docks → Custom Browser Docks*).
3. **Nom du dock** (*Dock Name*) : `Open-Delay` ; URL : l'adresse copiée. Validez avec **Appliquer** (*Apply*).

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

1. Sur le PC d'Open-Delay : **Paramètres** (*Settings*) → **Réseau local** (*Local network*) → activez **Autoriser l'entrée RTMP depuis le réseau local** (*Allow RTMP input from the local network*), **Enregistrer les réglages**, puis redémarrez le moteur (l'application de bureau le fait). Seule l'entrée média est ouverte au réseau ; le contrôle, le dock et l'overlay restent limités à ce PC.
2. Page **Multi-stream** (titre **Destinations**) : le panneau **OBS sur un autre PC (réseau local)** affiche l'adresse IP de ce PC. Si plusieurs réseaux sont détectés, choisissez celui que partage le PC d'OBS.
3. Sur la carte de chaque destination, sous l'adresse locale, **Depuis un autre PC (LAN)** donne une adresse de la forme `rtmp://<IP>:<port>/<chemin>~<secret>`. Copiez-la.
4. Dans l'OBS de l'autre PC : **Serveur** (*Server*) = cette adresse LAN ; **Clé de stream** (*Stream Key*) = votre clé habituelle, inchangée.
5. Si Windows demande l'autorisation pour Open-Delay, autorisez-le sur les **réseaux privés** uniquement, et vérifiez que le réseau est de type **Privé** dans Windows.

La partie après `~` est un secret propre à ce PC : sans lui, une connexion venue du réseau est refusée. **Régénérer le secret LAN** (*Regenerate the LAN secret*) en crée un nouveau après confirmation : les envois en cours ne sont pas coupés, mais chaque OBS distant devra recevoir la nouvelle adresse avant sa prochaine connexion. OBS sur le même PC qu'Open-Delay garde l'adresse `rtmp://127.0.0.1:...` sans secret.

Si aucune adresse n'est affichée, le PC n'a pas d'adresse IPv4 privée sur une carte Ethernet ou Wi-Fi active (les adaptateurs virtuels WSL/Hyper-V, VirtualBox, VMware ou Docker sont ignorés) : voir [Dépannage → Pare-feu](depannage.md#pare-feu).

## Sources

- Traductions officielles d'OBS Studio 31.1 : `UI/data/locale/{en-US,fr-FR}.ini`, `plugins/obs-x264` et `plugins/obs-nvenc` (dépôt `obsproject/obs-studio`, tag `31.1.2`) ; `data/locale` du dépôt `obsproject/obs-browser`.
- Interface Open-Delay : `ui/src/App.tsx`, `ui/src/components/OverlayEditor.tsx`, `ui/src/components/LanAccess.tsx`.
