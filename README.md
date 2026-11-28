# Open-Delay

Application Windows de délai pour streams. Gratuite, locale, sans compte ni activation. Interface français/anglais, moteur Rust indépendant et fenêtre Tauri avec fichiers intégrés.

## Fonctionnalités

- **Délai** : mode Instant (historique préparé, bascule immédiate) et mode Overlay (le direct continue pendant la construction), changement de cible, retour au direct, délai de 0 à 600 s, routes indépendantes.
- **Dump et Panic** : **Couper** retire les N prochaines secondes du différé (jamais diffusées, arrondi à l'image clé suivante) ; **Panique** revient au direct sans émettre aucun paquet différé. Depuis la régie, les raccourcis globaux et le Stream Deck.
- **Reconnexion d'OBS** : si l'encodeur se reconnecte avec un délai actif, le délai est reconstruit ; la destination reste déconnectée tant que l'historique ne couvre pas le délai, sans retour silencieux au direct.
- **Codecs relayés sans transcodage** : H.264/AAC classiques ; Enhanced RTMP vidéo H.264, HEVC, AV1, VP9 et audio AAC, Opus, FLAC, AC-3, E-AC-3, MP3 ; multipiste (dont la disposition Twitch Enhanced Broadcasting), messages RTMP agrégés, changement de configuration codec en cours de flux. Vérifié sur banc FFmpeg synthétique, pas encore avec un vrai OBS en Enhanced Broadcasting.
- **Diagnostic des réglages OBS** par route (intervalle d'images clés, B-frames, codec, résolution, i/s, débit, fréquence audio) d'après une table de limites par plateforme datée ; simple avertissement, sans effet sur le délai.
- **OBS sur un autre PC** : entrée RTMP réseau local facultative, protégée par un secret propre au PC dans l'URL LAN copiable ; régénérer le secret déconnecte les éditeurs LAN.
- **Serveur Twitch** : liste des serveurs d'ingest demandée à Twitch uniquement sur clic.
- **Ressources** : CPU et mémoire du moteur mesurés, occupation de l'historique.
- **Intégrations** : dock OBS, source overlay pilotée et éditeur d'overlay, raccourcis globaux, plugin Stream Deck (six actions).

Limites connues : un flux HEVC à GOP ouvert (CRA/RASL) n'est pas décodable juste après une coupe ; la première connexion à la plateforme attend la première image codée ; les essais longs et plateformes réelles restent à qualifier. Aucune supériorité de performances n'est revendiquée.

## Installation et mises à jour

Télécharger l’[installateur Windows x64](https://github.com/Cori-bot/Open-Delay/releases/latest) depuis les releases officielles. Les fichiers `.sig`, `latest.json` et `SHA256SUMS.txt` accompagnent chaque version.

Au premier lancement, Windows SmartScreen peut afficher « Windows a protégé votre ordinateur » (éditeur inconnu), car l’installateur n’a pas de certificat payant. Cliquer sur **Informations complémentaires → Exécuter quand même**. Vérifier au besoin l’empreinte du fichier avec `SHA256SUMS.txt`.

Dans **Paramètres → Mises à jour**, l’application vérifie la dernière version au démarrage et permet de télécharger puis installer à votre demande. Chaque paquet est vérifié avec la clé publique embarquée ; toute sortie connectée, même hors groupe, bloque l’installation. Le moteur s’arrête proprement avant le redémarrage. Les réglages sont conservés.

La signature des paquets updater est distincte du certificat d’éditeur Windows. La CI vérifie cryptographiquement la signature updater avant publication. La signature Authenticode est prévue dans le pipeline mais n’a jamais été exécutée faute de certificat : l’installateur publié n’est pas signé Authenticode. Le traitement du stream reste local ; la recherche et le téléchargement des mises à jour contactent GitHub.

## Utilisation

1. Ouvrir Open-Delay et suivre la configuration OBS/Streamlabs.
2. Renseigner l'URL du **serveur** de destination. Conserver la clé de stream dans OBS.
3. Copier l'URL RTMP locale affichée dans la sortie OBS correspondante.
4. Démarrer la sortie, préparer l'historique, puis choisir un délai. Le preset **0 s** revient au direct et annule une préparation.
5. Facultatif : ajouter l'URL d'overlay dans une source Navigateur 1920×1080, ou l'URL du dock dans les docks navigateur personnalisés.

Guides pas à pas : [OBS Studio](docs/guides/obs-studio.md), [Streamlabs Desktop](docs/guides/streamlabs.md), [Aitum Vertical](docs/guides/aitum-vertical.md) (non qualifié), [Stream Deck](docs/guides/stream-deck.md) et [dépannage](docs/guides/depannage.md). Index : [docs/guides](docs/guides/README.md).

Chaque route nécessite sa propre sortie OBS ; Open-Delay ne duplique pas une entrée vers plusieurs destinations. Le mode Instant utilise l'historique préparé. En mode Overlay, le direct continue pendant la construction, puis le contenu antérieur est rejoué. L'overlay est une source visuelle facultative ; il n'est pas ajouté automatiquement à OBS.

## Ports et données

Pas de serveur sur un port fixe 3000. Windows attribue deux ports libres au premier lancement ; Open-Delay les mémorise et les réutilise si disponibles. En cas de collision, il réserve d'autres ports, sans interrompre l'autre application. Les URLs affichées correspondent toujours aux ports effectivement liés ; recopier les URLs OBS si un port change.

La fenêtre native charge ses assets intégrés, jamais la page d'un serveur trouvé sur localhost. L'API, le dock et l'overlay restent loopback. L'option LAN expose uniquement l'entrée RTMP, après activation explicite ; une connexion venue du réseau doit porter le secret LAN dans son URL. Un publisher portant un autre nom ne peut pas remplacer une session active. La seule requête sortante du moteur est la liste des serveurs Twitch, sur demande.

Données : `%LOCALAPPDATA%/Open-Delay/`. `config.json` contient réglages et serveurs, sans clé de stream. `runtime.json` contient les adresses courantes pour le plugin, sans jeton d'authentification. Un verrou protège l'instance. L'historique média est temporaire, borné globalement à 2 Gio par défaut, avec cache de 64 Mio ; supprimé à l'arrêt et nettoyé après crash au lancement suivant.

Si un délai ne peut plus être soutenu, la sortie concernée s'arrête avec une erreur explicite. Aucun retour silencieux au direct. Une fermeture de fenêtre minimise au tray par défaut ; l'action Quitter demande confirmation si un stream est actif.

## Compiler

Prérequis : Windows x64, outils de compilation C++ Visual Studio, WebView2, Rust 1.93 ou supérieur, Node.js 24 ou supérieur, npm. Les dépendances résolues sont figées dans les lockfiles.

```powershell
npm --prefix ui ci
npm --prefix ui run build
cargo test
python scripts/notices.py
cargo check -p open-delay-desktop
```

Exécuter uniquement le moteur/dock :

```powershell
cargo run -p open-delay-service -- --data-dir .local/dev --ui-dir ui/dist
```

L'exécutable affiche les adresses réellement réservées. Arrêt propre par Ctrl+C. Pour des données isolées, toujours fournir un autre `--data-dir` ; deux instances ne peuvent pas partager le même dossier.

Application native et installateur :

```powershell
cargo install tauri-cli --version 2.12.3 --locked
cd desktop
cargo tauri dev
cargo tauri build --bundles nsis
```

Les builds de distribution exigent `TAURI_SIGNING_PRIVATE_KEY` et `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`. Ne jamais les placer dans les sources. Le pipeline publie un installateur et un manifeste updater signés sur les tags stables `vX.Y.Z`, après validation. Voir [docs/RELEASING.md](docs/RELEASING.md). Pour un build local sans artefacts updater, fournir une configuration Tauri de développement qui désactive `bundle.createUpdaterArtifacts`.

## Tests média

FFmpeg n'est pas embarqué dans le produit. Fournir des exécutables FFmpeg/ffprobe de confiance pour le banc synthétique local :

```powershell
python tests/media_e2e.py --ffmpeg C:/outils/ffmpeg/bin/ffmpeg.exe --mode instant
python tests/media_e2e.py --ffmpeg C:/outils/ffmpeg/bin/ffmpeg.exe --mode overlay
```

Le banc crée une vidéo avec compteur et deux chirps audio non périodiques, enregistre la sortie, compare les hashes de payload, les DTS, les points de coupe A/V et le décodage. Aucun accès à l'écran, à OBS ou à une plateforme publique. Résultats dans `.local/media-tests/`. Voir [VALIDATION.md](VALIDATION.md).

## Performances

Mesures locales reproductibles avec `scripts/bench.py`, détaillées dans [docs/BENCHMARK.md](docs/BENCHMARK.md). Build release, AMD Ryzen 7 5800XT (8 cœurs, 16 threads), 31,9 Gio de RAM, Windows 11 Pro, source synthétique H.264 1080p30 6 Mb/s + AAC, délai Instant 30 s :

| Banc | CPU moyen (machine entière) | CPU p95 | Mémoire de travail max |
|---|---|---|---|
| 1 route, 120 s | 0,115 % | 0,391 % | 59,7 Mio |
| 4 routes, 60 s | 0,517 % | 2,148 % | 101,3 Mio |

Ces chiffres valent pour cette machine et cette source seulement.

## Comparaison avec InstantDelay

Faits sur InstantDelay relevés sur ses pages publiques le 25/11/2026 ([site](https://instant-delay.com/), [journal](https://instant-delay.com/changelog), [notes v3.0.0](https://github.com/Lypningeuh/Instantdelay-releases/releases/tag/v3.0.0)) ; détail et sources dans [docs/MARKET_BENCHMARK_ANALYSIS.md](docs/MARKET_BENCHMARK_ANALYSIS.md) § 3.1.1 et § 3.6. Aucun essai côte à côte n'a été fait.

| Critère | Open-Delay 0.2.2 | InstantDelay 3.0.0 (11/06/2026) |
|---|---|---|
| Accès | Gratuit, sans compte ni activation, code source disponible (vente interdite) | Code fermé ; essai 30 jours, puis 5,99 €/mois, 49,99 €/an ou 129 € à vie, une licence par PC |
| Modes | Instant et Overlay, retour au direct, Dump et Panic | Instant (15 à 600 s) et Overlay ; aucune fonction de dump annoncée sur le site public (absence non vérifiée sur le produit) |
| Logiciels et destinations | OBS Studio (procédure de référence), Streamlabs (libellés à confirmer), Aitum Vertical (non qualifié) ; tout serveur RTMP/RTMPS | Annoncés : OBS 27+, Aitum, SE.Live, Streamlabs, Restream ; Twitch, YouTube, Kick, TikTok, Restream.io, serveur personnalisé |
| Codecs et multipiste | Enhanced RTMP, multipiste et audio multipiste relayés, vérifiés sur banc synthétique seulement | Twitch Enhanced Broadcasting, audio multipiste et flux vertical (bêta) annoncés |
| Réglages OBS | Diagnostic en direct par route | Vérification de la configuration OBS annoncée |
| Stream Deck | Plugin à six actions, jamais testé sur un appareil réel | Plugin officiel annoncé |
| Ressources | Mesurées localement (tableau ci-dessus) | « 0-15 mb » de mémoire annoncé par l'éditeur ; stockage du buffer non documenté |
| Installateur | Non signé Authenticode | Non relevé dans les sources consultées |

Ce qu'Open-Delay n'a pas encore : validation avec un vrai OBS en Twitch Enhanced Broadcasting, essais longs sur plateformes réelles, test sur un Stream Deck physique, installateur signé Authenticode, qualification d'Aitum Vertical et de Streamlabs, comparaison mesurée face à InstantDelay sur le même flux et la même machine.

## Stream Deck

Plugin original et instructions dans [integrations/streamdeck](integrations/streamdeck/README.md) et le [guide Stream Deck](docs/guides/stream-deck.md). Six actions : Set Delay, Go Live, Toggle Delay, Status, Dump, Panic. Mise à jour par événements SSE, pourcentage de préparation sur la touche. Découverte des ports via `runtime.json`, jeton uniquement en mémoire, nouvelle session automatique quand le moteur redémarre (identifiant d'instance). Stream Deck 7.1 ou supérieur et runtime Node 24. Le paquet est généré par l'outil officiel Elgato ; aucun plugin tiers requis.

## Architecture et contribution

`crates/rtmp` : handshake, chunks et AMF. `crates/core` : états, commandes, configuration et anneau disque. `crates/service` : transport, ordonnancement et API. `desktop` : shell natif. `ui` : application, dock et renderer overlay.

Voir [CONTRIBUTING.md](CONTRIBUTING.md), [DESIGN.md](DESIGN.md) et [docs/API.md](docs/API.md). Les preuves de recherche privées et ressources propriétaires sont exclues de la distribution.

## Licence

[Open-Delay Source-Available License 1.0](LICENSE) : utilisation, modification, contributions et forks gratuits autorisés ; vente du logiciel ou accès payant à ses fonctions interdits. L'utilisation par un streamer monétisé est autorisée. Cette restriction signifie **source disponible**, et non licence open source OSI. Les dépendances conservent leurs propres licences.
