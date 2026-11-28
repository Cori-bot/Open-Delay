# Audit fonctionnel d’Open-Delay — 25 novembre 2026

Périmètre testé sur Windows x64 : branche `fix/audit-2026-11`, commit `2a87548`. Trois audits parallèles ont couvert le moteur média, l’interface et la livraison Windows avec Stream Deck. Les essais média utilisent FFmpeg 9.1, une source synthétique et des ports locaux. Le comparatif s’appuie sur les publications d’InstantDelay 3.0.0 de Lypning.

**Verdict.** Les parcours principaux H.264/AAC fonctionnent dans les essais de base. Une coupure de la source pendant un délai actif crée une fenêtre de diffusion presque en direct à la reconnexion. Ce défaut bloque la qualification de la protection anti-stream-sniping. Les résultats disponibles ne permettent pas d’établir une supériorité globale.

## Vérifications réussies

- Rust : formatage, Clippy strict et 118 tests du workspace, dont 7 tests desktop.
- Média standard : les trois scénarios FFmpeg Instant, Overlay et multiroute passent. Aucun écart de payload vidéo ni régression de DTS observé. Décodage propre et écart maximal aux coupes de 16 ms en Instant et de 19 ms en Overlay. Le flux B conserve son délai lorsque la destination de A tombe. A retrouve son délai après reconnexion à sa destination.
- Web : lint, compilation TypeScript/Vite, 48 tests Vitest et six suites Playwright. La suite Overlay a réussi après relance isolée à la suite d’un timeout. Les parcours Chrome avec service local isolé valident notamment l’assistant, les réglages et l’overlay piloté avec une page source indépendante.
- Desktop : démarrage du binaire natif de développement avec Vite, profil local et WebView2 isolés. Le pont Tauri atteint le moteur, la session est authentifiée et les réglages sont lus. Fenêtre de 960 × 640 minimum, redimensionnement et maximisation possibles et zoom bloqué comme prévu. Le test porte sur le build de développement.
- Livraison : 26 tests Stream Deck, validation officielle Elgato et 6 tests des scripts de release. Pour l’installateur local du tag `v0.2.2` (`7890d1b`), SHA-256 conforme, signature de l’updater vérifiée sur l’artefact exact et un artefact altéré est refusé. L’exécutable est sans signature Authenticode. L’installateur vérifié précède la branche auditée.

## Constats priorisés

| Priorité | Constat | Preuve et zone concernée |
| --- | --- | --- |
| P0 | Reconnexion de la source avec délai actif. Les nouvelles images sont transmises avant que le délai soit redevenu effectif, en Instant comme en Overlay. | Boucle locale avec consigne de 4 s, nouvelle session et délai effectif à 0. Premier échantillon à 524 ms de latence observée avec 24 835 octets transmis dans chaque mode. L’état reste sans protection durant au moins 3,48 s en Instant et 3,92 s en Overlay entre le premier et le dernier échantillon observés. Le contrôleur restaure l’intention, mais la lecture démarre avec `Pending::Initial`. [Contrôleur](../crates/core/src/controller.rs#L451), [démarrage lecture](../crates/service/src/engine.rs#L1230), [choix du premier paquet](../crates/service/src/engine.rs#L1547). |
| P1 | Deux images de segments différents reçoivent le même horodatage de présentation lors d’un retour au direct avec des B-frames. | Essai Instant H.264 1080p60, GOP 2 s, deux B-frames, 6 Mbit/s. FFprobe mesure deux images à 21,541 s avec des DTS distincts. FFmpeg signale un horodatage non croissant, y compris sans arrondi à la cadence de sortie. Le nouvel ancrage tient compte des DTS et conserve le décalage de présentation encodé. [Ancrage](../crates/service/src/engine.rs#L1214), [réécriture](../crates/service/src/engine.rs#L1474). |
| P1 | Stream Deck peut rester bloqué sur un ancien état après redémarrage du moteur dans la même application avec un port fixe. | Reproduit avec le client et le contrôleur du plugin : une session neuve renvoie `OFF` avec une séquence basse, le bouton conserve `LIVE`. Le client associe l’instance à l’URL et au PID qui, dans ce cas, restent identiques. [Découverte](../integrations/streamdeck/src/client.mjs#L125), [curseur de statut](../integrations/streamdeck/src/client.mjs#L76). |
| P1 | Une modification d’adresse de route depuis une deuxième session laisse l’adresse précédente affichée dans Destinations. | Reproduit avec Chrome et un service isolé. Le flux d’événements arrive, mais l’interface ne recharge pas les routes lorsque seuls `local_app` ou `upstream_url` changent. Un rechargement affiche les nouvelles valeurs. [Détection d’écart](../ui/src/engineLogic.ts#L19), [abonnement](../ui/src/useEngine.ts#L135). |
| P1 | Les opérations synchrones sur le fichier d’historique prennent un verrou commun aux routes. | Revue de code. Un ralentissement disque peut bloquer simultanément l’entrée et la sortie de plusieurs routes. Le moteur ne transmet pas non plus au contrôleur le nombre de paquets retenus, utilisé pour anticiper les limites de capacité. [Écriture](../crates/service/src/engine.rs#L698), [métriques](../crates/service/src/engine.rs#L821), [lecture](../crates/service/src/engine.rs#L1468). |
| P1 | La protection prévue pour l’entrée RTMP en LAN n’est pas appliquée à l’admission. | Revue défensive. Le secret existe dans le cœur et l’admission ne le vérifie pas. Les connexions LAN et locales partagent le même plafond. [Écoute](../crates/service/src/lib.rs#L335), [admission](../crates/service/src/engine.rs#L389). |
| P2 | « Revenir au direct » peut encore transmettre des paquets de l’ancien segment pendant l’attente d’une image clé. | Revue de code. Le chemin normal attend un point de coupe décodable. L’action dédiée `Dump` du plugin Stream Deck affiche actuellement `N/A`. [Sélection des paquets](../crates/service/src/engine.rs#L1553), [action Stream Deck](../integrations/streamdeck/src/controller.mjs#L38). |
| P2 | Le popup d’overlay peut rester affiché après un changement de langue pendant son animation. | Reproduit dans Chrome avec API simulée. Le popup reste présent après 4,2 s alors qu’il doit disparaître à 3,5 s. Le changement de langue annule le minuteur sans le réarmer. [Minuteur](../ui/src/OverlayRenderer.tsx#L54). |
| P2 | La CI de publication contrôle la forme de la signature updater et laisse la vérification cryptographique à l’application. | Revue du workflow. Un contrôle avec la clé publique et l’installateur exact manque avant la publication. La signature de l’ancien installateur a été vérifiée manuellement pendant l’audit. [Validation des métadonnées](../scripts/release_metadata.py#L37), [workflow](../.github/workflows/release.yml#L96). |

## Résultats du comparatif

| Critère | Open-Delay | InstantDelay 3.0.0 |
| --- | --- | --- |
| Accès et coût | Gratuit, sans compte ni activation, code consultable. [README](../README.md#L1) | Essai de 30 jours puis licence payante. [Site officiel](https://instant-delay.com/) |
| Délai et multi-diffusion | Instant et Overlay, retour au direct et deux routes indépendantes validés en local. Une sortie d’encodeur par route. | Instant, Overlay et routes multiples documentés. Une route RTMP par destination. [Notes de version](https://github.com/Lypningeuh/Instantdelay-releases/releases/tag/v3.0.0) |
| Compatibilité | H.264/AAC. Enhanced RTMP et audio multipiste refusés. [Validation des codecs](../crates/service/src/engine.rs#L717) | Twitch Enhanced Broadcasting, audio multipiste et flux vertical bêta annoncés, avec alertes de compatibilité OBS. [Notes de version](https://github.com/Lypningeuh/Instantdelay-releases/releases/tag/v3.0.0) |
| Continuité après coupure | Destination déconnectée : reprise avec délai validée. Encodeur déconnecté : perte temporaire de la protection confirmée. | Améliorations de récupération annoncées. Équivalence sur le scénario d’encodeur à mesurer. [Notes de version](https://github.com/Lypningeuh/Instantdelay-releases/releases/tag/v3.0.0) |
| CPU, mémoire, disque et latence | Mesures de continuité limitées aux scénarios du moteur. Comparaison des coûts système ouverte. | Chiffres publiés par l’éditeur. Comparaison sur un flux et une machine identiques ouverte. [Site officiel](https://instant-delay.com/) |

## Épreuves pour qualifier la sortie

1. Couper puis reconnecter l’encodeur avec un délai actif, en Instant et Overlay. Vérifier que la nouvelle session ne présente aucune image ni audio avant le délai cible, puis que la commande « Revenir au direct » annule cette reconstruction.
2. Sur OBS et une destination RTMPS de test, vérifier H.264/AAC en 1080p60, GOP de 2 s, B-frames et multi-diffusion pendant 8 h. Mesurer le délai réellement livré, les images rejetées, l’écart audio/vidéo et les interruptions. Couvrir Twitch Enhanced Broadcasting et l’audio multipiste avant de revendiquer la parité sur ces entrées.
3. Rejouer un corpus identique sur les deux applications. Comparer les latences de commande au 95e percentile, le délai réellement livré, la dérive audio/vidéo, les pertes et les profils CPU, mémoire et disque.
4. Valider la migration entre deux versions Windows sur un profil propre, les raccourcis et notifications WebView2, le dock et la source Navigateur dans OBS, ainsi que les touches d’un Stream Deck physique. Exécuter les scénarios FFmpeg en CI pour couvrir les régressions média à chaque version.

## Preuves locales

- Flux standards : `.local/media-tests/instant-20261125-201744`, `.local/media-tests/overlay-20261125-201744` et `.local/multiroute-tests/20261125-201743`.
- Flux 1080p60 avec B-frames : `.local/media-tests/instant-20261125-201935`.
- Reconnexion de la source : `.local/audit-publisher-reconnect.py`, traces dans `.local/multiroute-tests/20261125-201905/events.jsonl` et `.local/multiroute-tests/20261125-201923/events.jsonl`. La latence citée est la différence entre les horodatages de source et de sortie du moteur, avant toute latence de lecteur.
- Démarrage natif : `.tmp/audit-native-webview/result.json`.
