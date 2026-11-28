# Open-Delay — réalisation et critères de parité

**État implémentation 0.1 :** voir [README](../README.md), [DESIGN](../DESIGN.md) et [VALIDATION](../VALIDATION.md). La direction visuelle ID4 et les ports OS automatiques remplacent les choix violet/3000 ci-dessous. Le reste de ce document conserve le dossier et les jalons de recherche ; les fonctions avancées non validées ne sont pas revendiquées.

**Preuves complémentaires :** [tests média compatibles Instant/Overlay](research/media-compatibility-followup.md). Replay Instant et retour live mesurés ; Overlay atteint 15 s mais bloque le retour live via état global. Parité intégrale et supériorité de performance restent à valider.

8 novembre 2026. Cette version remplace le premier plan, insuffisant pour une reconstruction fidèle. Aucun moteur Open-Delay n'est implémenté. La parité média et la supériorité de performance ne sont pas démontrées.

## 1. Référence et preuves

Référence fixée : InstantDelay **3.0.0**, EXE SHA-256 `6d508b51f74a97665d2edc1b5888976ba4aaceb6afa4b31261e88ef9802f655b`, plugin Stream Deck **3.2.0**. Objectif : application gratuite de même qualité visuelle et capacité fonctionnelle, appelée Open-Delay, puis performances au moins comparables mesurées dans les mêmes conditions. Évaluer séparément contrôles, rendu et média ; un plan ne démontre pas le fonctionnement d'un clone.

La nouvelle recherche a récupéré **dix ressources frontend exactes** HTML/JS/CSS du binaire. Bornes, hashes et provenance établis ; le frontend n'est plus une inconnue générale. Backend Rust et projet original non récupérés. Diagnostics embarqués : mécanismes corroborés statiquement, pas trace d'exécution.

Documents normatifs : [récupération native](research/native-recovery.md), [spécification UI détaillée](research/recovered-ui-spec.md), [spécification média et tests M01–M12](research/media-behavior-spec.md), [matrice de preuves](research/parity-evidence-matrix.md), [plugin](research/streamdeck-protocol.md), [sources publiques corrigées](research/instant-delay-public.md), [ADR](adr/0001-open-delay.md). Preuves runtime supplémentaires : [résultats du banc local](research/runtime-media-results.md), [schémas API sans valeurs sensibles](research/api-runtime-shapes.json), [codes d'accès](research/api-access-observations.json), [captures et limites](research/screenshot-catalog.md).

Les ressources propriétaires extraites restent des pièces d'analyse locales, jamais intégrées au produit ou au dépôt public. Réimplémentation avec code, nom, logo et illustrations originaux. Une observation runtime de l'application réelle doit compléter ces contrats ; ni les mocks frontend ni un autre serveur sur le port attendu ne prouvent un comportement du moteur.

## 2. Choix et divergences explicites

- Windows 10/11 x64 d'abord, FR/EN, local, gratuit, sans compte ni activation. PR et forks gratuits autorisés, vente interdite : **source disponible**, pas open source OSI. Texte juridique à terminer selon [politique retenue](LICENSE-POLICY.md).
- Moteur indépendant Rust/Tokio, UI Tauri 2/TypeScript/React proposée ; dépendances figées après vérification de licence et spike. Fork/code GPL InstantClone exclu de notre distribution restreinte.
- **Clés plateformes conservées dans OBS/Streamlabs**, application configurant les URLs de serveurs. Le proxy reçoit nécessairement la clé publish en mémoire et la transmet, sans la persister ni la journaliser. Le coffre de clés proposé initialement est annulé : ce serait une divergence.
- Routes entrantes indépendantes, pas fanout d'une entrée vers plusieurs sorties pour prétendre parité. Fanout éventuel : extension séparée.
- Hiérarchie, densité et qualité visuelle rapprochées avec assets originaux. Le thème clair global de l'application n'est pas établi ; seuls des thèmes clairs d'overlay sont attestés.
- Améliorations explicites : contrôleur central dédupliqué, événements bornés plutôt que polling permanent, sécurité et budgets de ressources. Elles ne changent pas silencieusement le sens des commandes.
- Roadmap officielle retrouvée : 12 éléments datés 2026.11.08, dont dix terminés. Support automatique/proactif prévu et référencement OBS exploré : intentions, pas fonctions livrées à reproduire.

## 3. Spécification de l'application

Les valeurs et branches exactes sont dans le rapport UI ; ce chapitre fixe la livraison sans recopier les sources propriétaires.

### Navigation et dashboard

Sept pages : Dashboard, Multi-stream, Overlay, Stream Deck, Setup, Help, Settings ; langue persistante. Référence visuelle : sidebar 200 px, top bar 56 px, fond très sombre/violet, chiffre central animé, cartes plateformes ; adaptations 768/480 px et motion réduite. Shader décoratif suspendu hors visibilité, fallback statique.

Presets 0/15/30/60 s ; saisie entière 0–600 s, valeur initiale frontend 30 s, stepper et Entrée. Deux modes : **Instant**, **Overlay** (ancien Normal). Action principale porte retour live/désactivation ; ancien bouton Skip masqué, ne pas le rendre visible en se fondant sur sa seule présence DOM. Transport, délai effectif et consigne séparés, buffer disponible, progression/ETA, récupération/dégradation prioritaires. IN/OUT : octets cumulés, chunks en aide ; pas un débit supposé.

Instant prépare par défaut 60 s ; choix 15/30/45/60/90/120/180/240/300/600 s. Demande supérieure : action explicite Prepare & Enable, préparation puis activation quand suffisamment prêt. Désactivation/déconnexion/changement de mode annulent l'attente. Suggestion d'enregistrer le délai supérieur comme défaut futur.

**À confirmer par trace :** le frontend désactive un Instant déjà actif quand on applique un preset non nul, au lieu de changer sa cible. Reproduire seulement si comportement réel voulu confirmé, sinon corriger comme divergence annoncée. `Set Delay 0` du plugin est également contradictoire : aide Go Live, mais repli JavaScript vers 15. Ne pas copier ce défaut silencieusement.

### Routes, onboarding, réglages

Six cartes : Twitch, TikTok, Kick, YouTube, Restream.io, Custom RTMP. Route : identité/nom/plateforme/application RTMP locale/upstream/activation/groupe, aucun champ stream key. Activation sans serveur ouvre édition ; draft conservé jusqu'au succès. Refus édition/désactivation/suppression d'une route en streaming ; Twitch par défaut non supprimable. Vérifier admission backend et isolation des autres routes.

Onboarding Open-Delay : logiciel OBS/Streamlabs → plateforme/serveur → pointer vers URL locale en gardant sa clé → source overlay → extras dock/Stream Deck → terminer. Supprimer seulement barrière commerciale. RTMP/RTMPS avec hostname validé, succès sauvegarde avant progression, précédent/suivant et erreurs explicites.

Paramètres : lancement Windows, quitter/minimiser tray, ingest Twitch, délai préparé, quatre hotkeys et réseau. Les défauts fermeture ont changé dans l'historique : relever profil neuf 3.0. Raccourcis sans combinaison par défaut ; custom delay 60 s, 1–600 ; modificateur ou F, doublon refusé, Escape annule, Delete/Backspace efface. Global desktop seulement, fallback focus du dock navigateur.

Loopback réseau par défaut ; option LAN pour OBS Bind to IP, avertissement exposition/redémarrage et URLs IPv4 copiables. La retirer serait un écart de parité. Livraison après durcissement, jamais ouverte par défaut. Ports référence ingest 1935 et API/dock/overlay 3000 : détecter collision et afficher erreur claire, jamais charger un autre serveur comme si c'était Open-Delay.

### Overlay et intégrations

Canvas transparent 1920×1080, six positions et marge de référence 32 px ; badge/popup, preview live/building/delayed. Thèmes Minimal/Studio/SaaS/Signal/Dark Glass/Light Glass ; couleurs, badge XS/S/M/L, popup S/M/L/XL, coins 0–100 défaut64, texte48 caractères, dépendances icône/texte. Défauts et sérialisation URL fixés dans rapport UI.

Modifier les réglages produit une URL à recopier dans OBS, pas une mise à jour automatique de la source existante. Paramètres preview exclus de l'URL finale. Instant : pas de popup, badge live masqué sauf option. Overlay : popups lors transitions, pas à première lecture. Erreur statut masque badge ; hotkey masque ensemble. Alignement temporel avec média retardé encore à mesurer.

Dock et plugin Open-Delay indépendants pilotent même contrôleur. Stream Deck : Set Delay/Skip to Live/Toggle/Status, Multi Actions pour trois premières ; états OFF/CONN/REC/DEG/BUILD/WAIT/%/LIVE/délai, On/Off persistants. État frais ou commande conditionnelle, statut effectif après réponse, refus visible et pas double toggle sur retry.

Help/Setup/Stream Deck : guides et diagnostic. Quatre tutoriels officiels OBS/Streamlabs/Aitum Multistream/Vertical identifiés comme références ; produire nos médias originaux. Compatibilité OBS : conseils H.264/GOP2s/B-frames réduites si problème/Kick≤1080p ; warnings distincts codec inconnu, keyframes absentes/éloignées, réordonnancement, timestamps irréguliers/startup long. Ces recommandations ne remplacent pas des tests.

## 4. Moteur et contrats

Chemin : OBS → RTMP listener → messages complets par CSID → contexte/configurations/pistes et buffer → ordonnanceur/pacing → destination RTMP/RTMPS. Pas de transcodage nominal. Contrôleur propriétaire des commandes/transitions/curseurs et générations, tâches ingest/egress distinctes, files bornées en octets.

| Sujet | Spécifiable maintenant | Trace nécessaire avant parité déclarée |
|---|---|---|
| Instant OFF | Live avec préparation, gardes prêt/dégradation/transition | Durée réelle, marge GOP, ressources |
| Instant ON | UI retour au feed passé, diagnostic BACKWARD jump/frontière propre | Images/audio répétés, première keyframe, durée bascule/délai atteint |
| Retour live Instant | Micro-drain/parking near-live dans diagnostics | Contenu sauté, audio, latence résiduelle/timeouts |
| Overlay construction | État building/ETA, diagnostics forwarding/handoff | Média exact pendant attente ; site « encore live puis activation » ne démontre pas continuité/freeze/replay |
| Overlay actif/live | Préambule/keyframe/pacing et retour live statiques | Ordre headers, timeline, rendu et alignement overlay |
| Pannes | Récupération et refus dégradé présents | Retries/backoff/timeouts, maintien délai ou coupure |
| Multistream | Routes/ownership/supersession | Identité des flux parallèles et isolation remplacement |
| Enhanced RTMP | Annonces et diagnostics multipiste | Codecs/pistes/vertical réellement valides |

Ne pas remplacer ces trous par des suppositions. Invariants Open-Delay : budgets bornés, erreur explicite, jamais perte de protection silencieuse. Si la référence diverge, consigner un écart volontaire plutôt qu'imiter un défaut.

- Timeline source 64 bits par génération, wrap/reset/DTS/PTS distingués, composition et synchro A/V conservées. Sortie monotone et pacing temps réel. Bascule à message complet et début décodable ; contexte/headers/CSID remis en cohérence. Équations du rapport média = conception indépendante, pas backend décompilé.
- Buffer Open-Delay proposé : anneau disque 2 GiB, cache64 MiB, index/files dans budget global, préallocation avant stream. Ce mécanisme n'est pas observé dans InstantDelay. 10Mb/s×600s/8≈750Mo avant marges ; refuser durée non soutenable, disque lent/plein → dégradé, aucune croissance illimitée.
- API Open-Delay versionnée : instantané/événements séquencés, commandes identifiées/dédupliquées, refus+raison/statut ; souhaité/effectif, transition, buffer prêt/max/dégradé/raison, récupération/routes/compatibilité/compteurs. Attente Prepare & Enable dans le contrôleur pour définir son effet fenêtre fermée : amélioration explicite.
- API client référence connue : status/session, delay/skip, Instant mode/toggle, overlay/toggle, routes/network/diagnostics/update et pont Tauri. Tableau rapport UI comme base de tests, aucun endpoint commercial Open-Delay ; noms isolés du PE ne définissent pas un contrat.
- Sécurité : Origin/Host, contrôle authentifié, limites de corps/fréquence, token hors URLs diffusables, TLS vérifié et logs expurgés. GET session/header token HTTP référence établi ; WebSocket plugin distinct à tester. Clé plateforme transitoire seulement.

## 5. Jalons et critères de sortie

### J0 — Dossier de référence reproductible

Manifestes/hashes, captures sept pages/modales/tray/langues/états, dimensions et chaque champ : unité/borne/défaut/persistance/dépendance/effet/erreur. Associer chaque exigence à preuve publique, frontend ou runtime. Vérifier écran réel ; texte ancien secondaire s'il contredit version fixée. Mocks aux ports3010/3011/3012/3020 ne prouvent pas le moteur. Ne publier aucun extrait propriétaire.

### J1 — Trace média de référence, puis spike indépendant

Source synthétique compteur image/signal audio daté, ingest/destination entièrement loopback, receveur strict enregistrant RTMP+sortie décodée. Vérifier outils et destinations avant lancement, sans clé réelle/plateforme publique/modification OBS utilisateur. Le compagnon `rtmp_stress.exe` aide seulement après lecture de son aide et identification de ce qu'il teste : rig embarqué ≠ GUI.

M01–M12 obligatoires : Instant ON/OFF, croissance/autoactivation, preset actif, Overlay ON/OFF pendant construction, toggles rapides, GOP/B-frames, fragmentation/chunks/timestamps, saturation, coupures, supersession, multipiste/vertical, longue durée/wrap. Chaque essai garde config, commandes horodatées, statuts/captures, messages, sortie décodée et conclusion. D'abord H.264/AAC mono-route. Pas d'UI complète tant que spike corrompt le média ou dépasse budgets.

### J2 — Application quotidienne

UI/routes/onboarding gratuit/overlay/dock/hotkeys/tray/diagnostic/plugin sur moteur validé. Tests contrôleur/protocole/rendu pertinents, revues React/TypeScript/Rust lors implémentation. Comparer captures avec tolérance de rendu explicite ; aucune mention « protégé » quand délai effectif absent. Définir toutes différences voulues face aux défauts de référence.

### J3 — Parité avancée et robustesse

Routes parallèles isolées, LAN opt-in sécurisé, Enhanced RTMP/vertical/multipiste testés ; matrice par codec/piste/route. Pannes, commandes concurrentes/retry, mauvais token/origine, redémarrage/persistance, logs sans secret, update interdit en stream. Alpha mono-route ≠ parité3.0 complète.

### J4 — Performance et livraison

Baseline réelle puis Open-Delay même machine/source/encodeur/GOP/destination : live,15/60/600s,6/10/20Mb/s, visible/masqué,8h. CPU moyen/p95, private bytes et working set arbre WebView2, cache/I/O disque, débit, latences p50/p95/p99, erreurs décodage, délai effectif/dérive A/V. Textes CPU contradictoires de la référence ≠ mesures.

Cibles initiales non acquises : surcharge live locale p95<50ms, ACK commande p95<100ms, pas de corruption/régression timestamps/croissance mémoire soutenue. Mesurer ACK et bascule séparément. « Plus performant » exige données brutes comparables.

Installateur Windows, SBOM/notices, LICENSE, README/CONTRIBUTING/CI ; updater signé avant activation. Autorisation des comptes avant tests plateformes, publication GitHub séparée. Aucun dépôt publié par cette recherche.

## 6. Définition de terminé

### Résultats expérimentaux déjà obtenus

Le [catalogue à jour](research/screenshot-catalog.md) distingue fenêtres natives, 14 captures du dock réel (sept pages dans deux langues), aperçus overlay et échantillons de l'éditeur. Les quatre fragments natifs ne sont pas des écrans ; les previews overlay ne sont pas un flux live. Certaines images ont été prises pendant une animation : les conserver comme échantillons temporels, pas comme référence d'un état final net. L'état backend initial réellement observé après onboarding était Overlay avec buffer 60 s, même si le HTML sélectionne Instant : le profil backend prime sur le défaut HTML.

Les lectures API conservent les types sans valeurs sensibles. Codes observés : status sans token 200, routes sans/mauvais token 401, session Origin étrangère 403, session Origin loopback 200 ; status avec Origin étrangère reste 200. Ce dernier code ne démontre ni lecture cross-origin autorisée par un navigateur ni accès en écriture. Tester séparément chaque route, méthode et politique CORS ; aucune faille générale déduite de ces seuls GET.

**Le banc direct FFmpeg fonctionne, pas encore le chemin média InstantDelay.** Sans l'application, 231/231 payloads retrouvent leur correspondance et la capture se décode sans erreur. Via l'application, la route réécrite échoue en taille RTMP ; à longueurs conservées, setup bloqué autour de connect/createStream, zéro image/audio. Une route peut afficher connected/instant_ready avec seulement cinq paquets/156 octets : ces états ne prouvent pas la circulation média. Les commandes Instant ont répondu buffer_not_ready, et aucune bascule delayed n'a été validée. Ne pas présenter le succès du cleanup harness comme succès du stream.

La [capture RTMP filaire](research/rtmp-wire-observations.md) établit une duplication exacte d'un préfixe de 140 octets sur la sortie application vers receveur : un nouveau header connect arrive alors que 32 octets du premier message restent attendus. La baseline directe avec le même relais se parse intégralement et publie le média. La fonction Rust responsable, la généralisation à OBS et l'hypothèse distincte de longueur AMF dans le premier essai restent inconnues. Aucune modification du binaire ni suppression du fragment dans un flux réellement relayé n'a été utilisée pour obtenir un faux succès.

**Critère bloquant avant M01 :** obtenir un publisher OBS ou client RTMP strictement compatible et un chemin complet de publication instrumenté. Valider le parseur indépendant sur connect AMF et frontières chunk 128 octets, notamment insertion/duplication d'un header au milieu d'un message. Tant qu'aucun média ne traverse, poursuivre la localisation du setup plutôt que répéter les scénarios de bascule.

**Spécification prête à reproduire :** contrôles/rendu reliés aux ressources et captures, média critique relié aux traces, persistance/erreurs définies, aucune décision utilisateur cachée dans un TODO, divergences listées. Algorithmes internes peuvent différer si entrées/sorties observées et invariants sont conformes.

**Parité validée :** même jeu d'essais référence/Open-Delay exécuté et comparé, fonctions avancées testées, limites publiées. Les fonctions seulement annoncées/statiques restent étiquetées. Même une recherche exhaustive ne valide pas un clone non implémenté.

État actuel : UI largement spécifiable et corroborée par captures, plugin détaillé, roadmap retrouvée, formes API observées ; backend original non récupéré. La baseline du banc direct est validée, mais l'application reste bloquée au setup RTMP dans ces essais ; chronologie média, bascules et performances comparatives non validées. Les preuves filaires et nouveaux essais doivent préciser ce blocage sans réintroduire les affirmations corrigées.
