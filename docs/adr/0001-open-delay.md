# ADR-0001 — Réimplémentation indépendante et parité observable

**Statut :** Proposé techniquement ; distribution confirmée, moteur non implémenté  
**Date :** 2026-11-08  
**Décideur :** Coridor

## Contexte

Reproduire capacités et qualité d'InstantDelay3.0, améliorer performances seulement après comparaison. Nouveau fait : dix ressources HTML/JS/CSS exactes récupérées du PE ; UI, valeurs et requêtes documentables. Backend Rust non récupéré, diagnostics statiques sans preuve de résultat média. Références : [UI](../research/recovered-ui-spec.md), [média/M01–M12](../research/media-behavior-spec.md), [récupération](../research/native-recovery.md), [matrice](../research/parity-evidence-matrix.md), [plan](../OPEN-DELAY-PLAN.md).

Gratuité et interdiction de vente des forks confirmées : **source disponible**, pas open source OSI. Pas de code/assets propriétaires dans produit ; pièces extraites locales seulement. Fork GPL InstantClone exclu de cette distribution. [Politique](../LICENSE-POLICY.md).

## Décision proposée et alternatives

Moteur indépendant Rust/Tokio sans transcodage nominal, Tauri2 avec UI TypeScript/React et assets originaux. Évaluer par mêmes entrées/commandes/sorties, pas par identité des algorithmes. **Clés plateformes restent OBS/Streamlabs** ; application configure URLs/routes ; clé publish reçue transitoirement, pas persistée/loggée. Annule la proposition initiale de coffre de clés côté application.

| Option | Évaluation | Décision |
|---|---|---|
| Rust/Tokio indépendant + Tauri | Coût moteur élevé, contrôle timelines/budgets/UI | Proposition retenue ; spike avant complet |
| Fork InstantClone | Rust public, disque/index et fonctions existants, non testé ici | Exclu par restriction de vente et licence GPL tiers |
| Electron + natif | UI riche, runtime supplémentaire, moteur toujours nécessaire | Non retenu ; aucune économie Tauri garantie sans mesure |
| FFmpeg piloté | Prototype fixe/banc utile, bascules spécifiques | Outil de test, pas moteur de parité supposé |

Sources InstantClone : [manifeste](https://raw.githubusercontent.com/Soulhackzlol/InstantClone/main/Cargo.toml), [licence](https://raw.githubusercontent.com/Soulhackzlol/InstantClone/main/LICENSE), [buffer](https://raw.githubusercontent.com/Soulhackzlol/InstantClone/main/src/buffer.rs). Aucun code repris. Figer dépendances RTMP après audit licence.

Tauri sépare cœur et WebView système sans garantir ressources ; capacités/CSP minimales et API locale sécurisée séparément. [Process model](https://v2.tauri.app/concept/process-model/), [Capabilities](https://v2.tauri.app/security/capabilities/).

## Architecture et conséquences

**Routage.** OBS→listener RTMP→messages/contextes/buffer→pacing→upstream RTMP/RTMPS. Routes indépendantes Twitch/TikTok/Kick/YouTube/Restream/custom ; pas fanout ajouté comme fonction référence. Ingest/egress tâches distinctes, contrôleur propriétaire transitions, annulation/générations ; updates anciennes connexions ignorées. Files bornées en octets, pas seulement nombre de messages. [Canaux Tokio](https://tokio.rs/tokio/tutorial/channels). Mono-route H.264/AAC pour spike ; complète seulement après multipiste/vertical/routes et pannes testés.

**Modes.** Deux modes : Instant et Overlay (ancien Normal). Retour au feed passé Instant confirmé comme contrat UI et corroboré par diagnostics BACKWARD jump, pas encore mesuré. Overlay expose building/ETA mais média pendant attente inconnu : ne pas affirmer gel, silence ou continuité en lisant site ancien. Fermer M04. Préparation/activation gardée par prêt/transition/récupération/dégradation ; attente Prepare & Enable centralisée côté contrôleur pour définir fenêtre fermée, amélioration explicite du frontend observé.

**Timeline.** Source64bits par génération, wrap/reset/DTS/PTS distincts ; composition/synchro préservées, sortie monotone et pacing. Bascules sur message complet/début décodable, replay contexte/headers et reset CSID. Règles du rapport média = notre conception, pas backend original. Si délai non soutenable : refus/dégradé visible, aucune perte de protection silencieuse ; coupure/reconnexion peut être nécessaire. Retries/timeouts de référence inconnus à mesurer, pas à inventer.

**Stockage.** Anneau disque proposé Open-Delay2GiB/cache64MiB, index/files inclus au budget, préalloué, réglable hors stream. **Non observé dans InstantDelay**, dont allocations/plafond restent inconnus. 10Mb/s×600s/8≈750Mo avant marge GOP. Disque lent/plein→dégradation/refus, aucune croissance infinie. Mesurer cache système/I/O en plus du heap ; disque ne supprime pas le coût système.

**Contrôle.** API versionnée instantané/événements séquencés, commandes identifiées/dédupliquées, refus+raison/statut. Même contrôleur UI/dock/hotkeys/plugin original. Souhaité/effectif, progression/max/capacité, récupération/routes/compatibilité/compteurs. Endpoints client référence réellement connus dans rapport UI ; aucun endpoint commercial. Noms isolés du PE insuffisants pour inventer un contrat ; HTTP session/token et WS plugin doivent être vérifiés séparément.

**Sécurité/réseau.** Loopback par défaut, Origin/Host/token, plafonds corps/fréquence, TLS vérifié, secrets absents exports/URLs/logs, clés plateforme en transit seulement. LAN explicite pour Bind to IP avec avertissement/redémarrage/tests ; pas activé par défaut. Collision ports ingest/API→erreur claire, jamais chargement d'un serveur tiers comme notre app.

**UI.** Sept pages/presets/préparation/cartes/routes/overlay/hotkeys/tray/diagnostics documentés, onboarding utile sans paywall. App sombre ; clair établi seulement overlay. Hiérarchie rapprochée, assets originaux, accessibilité et animations suspendues caché. Mocks et éléments masqués ne prouvent pas rendu effectif. Contradictions à trancher par trace : preset Instant actif désactive, plugin0→15, défauts fermeture historiques. Ne pas copier défauts ni les corriger silencieusement.

## Validation, limites et actions

**État expérimental actualisé :** [captures cataloguées](../research/screenshot-catalog.md) corroborent UI native/dock et previews, pas média live. [Schémas API](../research/api-runtime-shapes.json) conservés sans valeurs sensibles ; [GET d'accès](../research/api-access-observations.json) montrent status 200, routes sans/mauvais token 401, session Origin étrangère 403 et loopback 200. Status avec Origin étrangère 200 ne prouve pas une lecture navigateur CORS autorisée ni une faille d'écriture.

Le [banc local](../research/runtime-media-results.md) valide seulement sa baseline directe FFmpeg : 231/231 payloads identiques et décodage sans erreur. Via InstantDelay, setup RTMP bloqué avant média (erreur de taille avec chemins différents, puis attente createStream dans variante à longueurs conservées). La [capture filaire](../research/rtmp-wire-observations.md) établit une duplication de préfixe connect sur la sortie app ; le mécanisme Rust responsable reste inconnu. Aucun replay, live return ou alignement A/V validé ; connected/instant_ready avec cinq paquets de contrôle ne suffit pas. Le cleanup du harness n'est pas un critère de succès média.

**Gate ajouté avant spike de bascule/M01 :** source OBS ou client strict compatible, publication complète instrumentée, parseur indépendant testé sur connect et frontière chunk 128 octets avec header dupliqué/injecté. Borner la direction et la cause d'une anomalie de framing avant l'attribuer au proxy. Aucun nouveau run identique sans instrumentation nouvelle.

1. Dossier : identité/hashes, écrans/modales/états, champs et persistance reliés à preuves. Frontend propriétaire local ; roadmap12 éléments réelle, pas promesses futures en parité.
2. Trace locale : compteur image/audio daté, récepteur strict loopback, M01–M12. Pas clé réelle/compte/public. Rig embarqué ne valide pas GUI par simple association.
3. Fermer Overlay construction, bascule/alignement, saturation, recovery/supersession, Enhanced RTMP avant promesse média. Aucune liberté cachée dans ces inconnues.
4. Tests implémentation : payloads intacts hors encapsulation/timestamps, décodage et pistes préservés, retry/concurrence et refus cohérents, UI/plugin reflètent effectif.
5. Perf : même machine/OBS/flux/destination,0/15/60/600s,6/10/20Mb/s,visible/masqué,8h. CPU/arbreWebView/cache/disque/latences/dériveA/V. Cibles non acquises : surcharge live p95<50ms, ACKp95<100ms, budgets bornés, aucune corruption/régression. Mesurer ACK et bascule séparément. Supériorité non démontrée.
6. Packaging/notices/SBOM/LICENSE/contribution/CI ; updater signé, pas update en stream. Publication séparée de recherche.

Coût initial élevé car fidélité média vérifiable expérimentalement. L'UI est désormais largement spécifiable ; écrire plus de documentation ne remplace pas trace référence. Stockage et contrôle restent révisables après spike, divergences consignées.

- [x] Fixer référence et récupérer frontend pertinent avec provenance.
- [x] Corriger clés OBS, Overlay, roadmap et exclusion GPL.
- [ ] Captures runtime et tracesM01–M12, fermer contrats inconnus.
- [ ] Dépendances compatibles et spike indépendant.
- [ ] UI/overlay/dock/plugin originaux, comparaison parité.
- [ ] Robustesse/perf, licence et livraison.

Hypothèses techniques proposées : Windows x64, OBS, Twitch/YouTube pour premiers essais locaux, FR/EN, aucune télémétrie par défaut. Gratuité/vente interdite confirmées ; chiffres et architecture soumis aux essais.
