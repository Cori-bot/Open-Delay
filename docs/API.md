# Contrôle local Open-Delay v1

Le port est attribué par l'OS, puis mémorisé. Lire `runtime.json` ou le `service_info` natif ; ne pas supposer un port fixe. La fenêtre Tauri est servie depuis ses fichiers intégrés.

## Authentification

`GET /api/v1/session` avec `Origin` égal à l'origine locale de l'API retourne `{token, instance_id}`. Un navigateur de même origine est également admis via `Sec-Fetch-Site: same-origin`. Le jeton va dans l'en-tête `X-OpenDelay-Token`, jamais une URL ou un fichier. Host est limité à `127.0.0.1:<port>` et `localhost:<port>` (port lié), sinon `403`. Origines admises : l'origine locale de l'API (`127.0.0.1` ou `localhost`), les origines Tauri (`tauri://localhost`, `http(s)://tauri.localhost`) et, en build debug uniquement, le serveur Vite `:5173`. Toute autre `Origin`, et toute requête `/api/` marquée `Sec-Fetch-Site: cross-site` sans `Origin`, reçoit `403`. Jeton absent ou faux : `401`.

Seules `health`, `session` et `overlay-status` sont publiques (sans jeton). Trois quotas séparés : authentifié, public, et `overlay-status` à part (interrogé en continu par l'overlay d'OBS, il ne peut pas épuiser `health` ni `session`) ; 120 requêtes `/api/` par seconde et par catégorie, au-delà `429`. Les preflights CORS `OPTIONS` (sans jeton par spécification) ne sont décomptés d'aucun quota : saturer le quota public ne bloque pas les commandes de la fenêtre ; ils répondent `204` avec `Access-Control-Max-Age: 600`. Le jeton est comparé en temps constant (empreintes SHA-256). Corps de requête limité à 64 Kio. Toutes les réponses, refus du contrôle d'accès compris (`401`, `403`, `429`, preflight `204`), portent `Cache-Control: no-store`, `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY` et une CSP same-origin ; toute réponse à une `Origin` admise porte les en-têtes CORS, `401` et `429` compris, pour que la fenêtre puisse lire le refus (et renouveler sa session) au lieu d'une erreur réseau.

### Modèle de menace (sécurité)

- **Ce que le jeton protège** : l'API n'écoute que sur `127.0.0.1`. Le jeton, le contrôle `Host`/`Origin` et `Sec-Fetch-Site` empêchent une **page web** ouverte dans un navigateur (y compris par rebinding DNS) de lire ou de piloter le moteur : elle ne peut ni obtenir le jeton (`session` exige une `Origin` locale) ni l'envoyer.
- **Ce qu'il ne protège pas** : un **processus local** du même utilisateur peut appeler `session` en fixant lui-même `Origin`, lire `runtime.json` ou la mémoire du processus. Il a de toute façon accès aux fichiers d'Open-Delay (`config.json`, clés de stream). S'en défendre relève du système (comptes, antivirus), pas de l'API.
- **CSP de la fenêtre de bureau** : `connect-src` admet `http://127.0.0.1:*` car le port de l'API est attribué par l'OS au démarrage et n'est pas connu à la compilation. La portée reste la boucle locale, et chaque requête y reste soumise au jeton et aux contrôles `Host`/`Origin`. La CSP servie par l'API (dock, overlay) reste `connect-src 'self'`.
- **Entrée RTMP LAN** : voir « Entrée réseau local » ; flux et secret en clair, réseau privé de confiance uniquement.

Les erreurs produites par le moteur ont la forme `{success:false,message}` (plus `reason` quand il existe). Toujours en JSON :

| Statut | `reason` | Cas |
|---|---|---|
| `400` | `invalid_command` (`commands`) ou `invalid_body` (autres POST JSON) | Corps illisible ou de mauvaise forme : JSON invalide, `action` inconnue, champ obligatoire manquant, champ inconnu (faute de frappe, par exemple `route_id` pour `route_ids`), type faux. `detail` donne l'explication de l'extracteur |
| `415` | idem | `Content-Type` absent ou autre que `application/json` (`detail` idem) |
| `413` | idem | Corps de plus de 64 Kio |
| `422` | `invalid_route`, `invalid_preferences` | Valeur refusée par la validation ; `message` (anglais) nomme la règle |
| `404` | `unknown_route` | Route inconnue (suppression) |
| `409` | `route_connected`, `stream_active`, `routes_conflict`, `preferences_conflict` | Conflit d'état : route connectée, stream actif, configuration modifiée entre-temps (relire puis réessayer) |
| `503` | `shutting_down` | Le moteur s'arrête |

## Interfaces

| Méthode | Chemin | Auth | Contrat |
|---|---|---|---|
| GET | `/api/v1/health` | public | `{name,version,instance_id}` |
| GET | `/api/v1/session` | public, `Origin` locale exigée | `{token,instance_id}` (voir Authentification) |
| GET | `/api/v1/status` | jeton | Instantané (voir « Instantané de statut ») ; `500` si le contrôleur est indisponible |
| GET | `/api/v1/events` | jeton | SSE `event: status`, instantané initial, séquences croissantes, keepalive 15 s ; fermeture à l'arrêt |
| POST | `/api/v1/commands` | jeton | Commande identifiée, réponse `{success,reason,message,status,results}` ; HTTP 200 même en cas de refus, `500` si `reason:"config_not_saved"` (commande exécutée, configuration non enregistrée), `400`/`415` `invalid_command` si le corps est mal formé ou porte un champ inconnu (nommé dans `detail`) |
| GET/POST | `/api/v1/routes` | jeton | Lecture `{routes,revision}` ; POST d'une route complète pour ajout/modification, réponse `{success,routes,revision}` ; corps non conforme ou champ inconnu (faute de frappe) `400` `invalid_body` ; valeur refusée `422` `invalid_route`, route connectée `409` `route_connected`, modification concurrente `409` `routes_conflict`, échec d'écriture disque `500` |
| DELETE | `/api/v1/routes/{id}` | jeton | Suppression hors stream, même réponse ; la route `twitch` ne peut pas être supprimée (`422` `invalid_route`), route inconnue `404` `unknown_route`, route connectée `409` `route_connected` |
| GET/POST | `/api/v1/preferences` | jeton | Lecture directe (sans `lan_secret`) avec en-tête `ETag` ; POST complet, conditionnel si `If-Match` (ou champ `revision`), réponse `{success,restart_required,revision,preferences}` ; un `lan_secret` envoyé est ignoré. Corps non conforme ou champ inconnu, y compris dans `hotkeys` (seuls `revision` et `lan_secret` s'ajoutent aux champs des préférences) `400` `invalid_body`, le chemin du champ étant dans `detail` ; le chargement de `config.json` reste tolérant aux champs inconnus ; valeur refusée par la validation `422` `invalid_preferences` ; changement de port, mode, LAN ou budgets pendant un stream `409` `stream_active` ; conflit de révision `409` `preferences_conflict` |
| GET | `/api/v1/lan` | jeton | Entrée réseau local (C-6) : `{enabled,configured,restart_required,rtmp_port,addresses,routes}` ; seul endroit où le secret LAN apparaît (dans les URLs) |
| POST | `/api/v1/lan/regenerate` | jeton | Nouveau secret LAN, enregistré ; réponse identique à `GET /api/v1/lan` |
| POST | `/api/v1/twitch/ingests` | jeton | Serveurs d'ingest Twitch (C-7), **seule** requête sortante de l'API, uniquement sur ce POST explicite : `{source,cached,ingests:[{name,url_template,rtmps_url,priority,default}]}` ; 502/504 `{success:false,reason,message}` sinon |
| GET | `/api/v1/metrics` | jeton | Ressources mesurées (C-8) : `{process,history}`, chaque partie `null` si non mesurée |
| GET | `/api/v1/overlay-status` | public | État expurgé, aucune route/clé/préférence/URL upstream (voir « Overlay piloté ») |
| GET/POST | `/api/v1/overlay-control` | jeton | Configuration de l'overlay piloté (voir « Overlay piloté ») |
| POST | `/api/v1/overlay-test` | jeton | Test visuel borné de l'overlay (voir « Overlay piloté ») |
| GET | `/api/v1/diagnostics` | jeton | `{version,status,degraded,diagnostics_degraded,capabilities,logs}` : raison de dégradation du moteur (ou `null`), indicateur de journal corrompu, capacités et journaux bornés expurgés |
| POST | `/api/v1/shutdown` | jeton | Arrêt propre du moteur, `{success:true}`. Corps facultatif `{"force":bool}` (sans corps ni `Content-Type` : `force:false`). Tant qu'une route a un éditeur connecté (donc une sortie active, `status.is_connected`), l'arrêt est **refusé** : `409 {success:false,reason:"stream_active",message}`, rien n'est arrêté ; `{"force":true}` arrête quand même (après confirmation de l'utilisateur, fin de test). Fonctionne aussi dans l'application de bureau : le moteur s'arrête et la fenêtre indique qu'il faut le relancer depuis les réglages |
| GET | `/api/v1/focus` | jeton | `{available:bool}` : une fenêtre de bureau est attachée à ce moteur. Le dock OBS le lit pour choisir entre ramener la fenêtre et ouvrir un onglet |
| POST | `/api/v1/focus` | jeton | Demande à la fenêtre de bureau de revenir au premier plan (affichée, restaurée, focus), sur `page` si elle est donnée. La réponse signifie « demande acceptée » : la fenêtre est ramenée ensuite, de façon asynchrone, sur le fil principal de l'application (l'appel n'attend jamais la boucle d'événements). Corps facultatif `{"page"?: "dashboard"\|"routes"\|"overlay"\|"streamdeck"\|"setup"\|"help"\|"settings"}` ; tout autre champ ou page : `400` (`invalid_body` / `invalid_page`). Réponses : `{success:true,accepted:true}` ; `409 {accepted:false,reason:"no_desktop"}` pour un moteur lancé seul (sans l'application de bureau, le dock ouvre alors un nouvel onglet) ; `503 {accepted:false,reason:"stopping"}` pendant l'arrêt du moteur (demande ignorée) ; `503 {accepted:false,reason:"window_unavailable"}` si l'application n'a pas pu prendre la demande. L'application de bureau enregistre ce lien au démarrage et à chaque redémarrage du moteur, puis émet l'événement `focus-page` vers la fenêtre |

Toute autre adresse sert les fichiers de l'interface (`index.html` par défaut).

### Instantané de statut (`status`, événements SSE, `commands[].status`)

`{sequence, mode, overlay_hidden, buffer_ms, is_connected, effective_mode, desired_delay_ms, effective_delay_ms, transition_in_progress, routes, preferences, worst_route_state, route_state_counts, retention_ms}`, plus `version`, `instance_id`, `routes_revision`, `preferences_revision`, `endpoints` (`{api_base, rtmp_port}`, ports réellement liés) et, seulement s'ils existent, `degraded` (par exemple `controller_lock_poisoned`) et `configuration_warning` (configuration restaurée au démarrage). Le même document est renvoyé par `GET /status`, chaque événement SSE, le `status` des réponses de `commands` (état courant après la commande, y compris pour un retry dédupliqué) et l'événement natif `command-result`. `preferences` n'inclut jamais `lan_secret`.

`worst_route_state` : `state` le plus grave parmi les routes sélectionnées (`recovering` > `degraded` > `building_delay` > `transitioning` > `delayed`/`instant_delayed` > `live`), `idle` si aucune. `route_state_counts` : nombre de routes par `state`.

`RouteStatus` (chaque élément de `routes`) :

| Champ | Sens |
|---|---|
| `id`, `name`, `platform`, `enabled`, `include_in_group` | Configuration de la route |
| `is_connected`, `generation`, `revision` | Session de l'éditeur ; `generation` change à chaque connexion, `revision` à chaque commande appliquée |
| `transport_state` | `connected`, `recovering`, `error` ou `disconnected` |
| `effective_mode` | `live`, `building_delay`, `transitioning`, `instant_delayed` (mode Instant), `delayed` (mode Overlay) ou `degraded` |
| `state` | `recovering` pendant une reprise vers la plateforme, sinon `effective_mode` (une route déconnectée garde la valeur par défaut `live` : lire `is_connected`) |
| `desired_delay_ms`, `effective_delay_ms`, `actual_latency_ms` | Consigne, délai volontaire réellement appliqué, écart mesuré source → sortie |
| `buffer` | `{fill_ms, target_ms, ready, degraded, capacity_reason, size_bytes}` ; `capacity_reason` vaut `byte_budget` ou `entry_budget` quand la capacité limite le délai |
| `bytes_received`, `bytes_sent` | Compteurs de la session |
| `recovery` | `retrying` ou `idle` |
| `error`, `error_kind` | Dernier message (anglais) et sa nature : `transport` ou `capacity` |
| `recovery_reason` | `publisher_reconnect` pendant la reconstruction du délai après reconnexion d'OBS, `upstream_retry` pendant les nouvelles tentatives vers la plateforme |
| `resume_build` | Vrai tant que le délai conservé lors d'une reconnexion d'OBS est reconstruit (la route n'est jamais présentée en direct ni protégée pendant ce temps) |
| `cleartext_transport` | Serveur de destination en `rtmp://` : la clé de stream circule en clair |
| `warnings` | Diagnostics du flux reçu (voir « Diagnostic du flux OBS ») |

Commande : `id` unique (1–128 caractères), `action`, `route_ids` facultatif (32 au plus). Actions acceptées (`Action` dans `crates/core/src/controller.rs`) :

| `action` | Champs | Effet |
|---|---|---|
| `set_delay` | `delay_ms` | Délai cible ; `0` revient au direct. Mode `overlay` : tout allongement, y compris depuis un délai déjà appliqué, est construit derrière l'overlay (le délai en cours reste appliqué pendant l'attente, l'intervalle rejoué est du contenu overlay) ; une baisse est immédiate |
| `prepare_delay` | `delay_ms` | Même traitement que `set_delay` (préparation puis activation) ; envoyé par le plugin Stream Deck |
| `go_live` | — | Retour au direct ; annule une préparation et l'intention de reprise K1 |
| `toggle_delay` | `delay_ms` (facultatif, 15000 par défaut) | Direct si un délai est demandé ou effectif, sinon `delay_ms` |
| `set_mode` | `mode` (`instant` ou `overlay`) | Préférence globale (`preferences.mode`, enregistrée) : `route_ids` et le groupe sont ignorés, `results` est vide. Si le mode change, **toutes** les routes connectées ou en reprise K1 reviennent au direct, y compris hors groupe ou hors `route_ids` ; même mode : aucun effet. Voulu : chaque route lit le mode global (état `instant_delayed`/`delayed`, comportement de `dump`, préparation derrière l'overlay, intention K1), une route gardant un délai construit sous l'autre mode serait présentée et pilotée selon des règles qui ne sont pas les siennes |
| `toggle_overlay` | — | Masque ou affiche l'overlay (`overlay_hidden`), global, sans effet média |
| `dump` | `seconds` (1–600) | Voir ci-dessous |
| `panic` | — | Voir ci-dessous |

Délai entier 0–600000 ms ; zéro revient toujours au direct.

Refus globaux (`reason`, `results` vide) : `invalid_command_id`, `command_id_conflict` (même `id`, autre contenu), `invalid_delay`, `invalid_dump`, `stream_disconnected` (aucune route ciblée), `invalid_routes` (plus de 32 sélecteurs). Si au moins une route refuse : `success:false`, `reason:"partial_failure"`. Refus par route (`results[].reason`) : `unknown_route`, `stream_disconnected`, `recovering`, `buffer_degraded`, `byte_budget` ou `entry_budget` (le délai ne tient pas dans l'historique partagé), `activation_failed`, plus ceux propres à `dump` ci-dessous.

### `dump` et `panic` (K6, `capabilities.dump` / `capabilities.panic`)

`{"id","action":"dump","seconds":N,"route_ids"?}` coupe les N prochaines secondes du différé : ce contenu (source de la position de sortie courante à position + N) n'est **jamais** émis. N entier 1–600 (`reason:"invalid_dump"` sinon). Par route :

- **Arrondi au GOP** : la sortie reprend sur la première keyframe de la piste vidéo de référence à **position + N ou après** (jamais avant : une keyframe antérieure réémettrait du contenu coupé). La coupe réelle N' vaut donc N arrondi au GOP supérieur (au plus un intervalle de keyframes de plus). Il reste toujours au moins 1 s de délai : si la keyframe n'existe pas encore ou est à moins de 1 s du direct, la sortie est **gelée** (rien n'est émis) jusqu'à ce qu'elle le soit. Reprise avec les configurations de toutes les pistes, décalage commun, DTS strictement croissant par piste, chaque autre piste vidéo reprenant à sa propre keyframe (mêmes garanties qu'un seek).
- **Après** : le délai effectif devient délai − N'. Mode `instant` : ce délai réduit devient le délai choisi (`desired_delay_ms`), état `instant_delayed` ; il n'est pas reconstruit (une reconstruction instantanée rediffuserait justement la partie coupée) — renvoyer `set_delay` pour remonter. Mode `overlay` : la cible d'origine est reconstruite derrière l'overlay (état `building_delay`, la sortie reste protégée à délai − N' pendant l'attente, puis seek : l'intervalle rejoué est du contenu overlay). Jamais de retour au direct.
- **Refus** (`results[].reason`) : `stream_disconnected`, `recovering`, `buffer_degraded`, `transition_in_progress` (une bascule est en vol), `no_active_delay` (délai effectif nul), `dump_exceeds_delay` (N ≥ délai effectif : utiliser `panic` pour revenir au direct).

`{"id","action":"panic","route_ids"?}` : retour immédiat au direct **sans émettre aucun paquet différé** pendant l'attente de la keyframe live (contrairement à `go_live`, qui continue le segment différé jusqu'à cette keyframe). La sortie est gelée, puis reprend sur la première keyframe live (source ≥ dernière reçue au moment de la commande) précédée des configurations de toutes les pistes, timestamps monotones. Le gel est borné à 2 × l'intervalle de keyframes mesuré, entre 2 et 10 s (10 s si inconnu) ; au-delà la route s'arrête avec l'erreur explicite « Panic: no live keyframe within N s; output stopped » (même borne + 1 s pour un `dump`). Efface l'intention de reprise K1, y compris pour une route déconnectée. Sur une sortie déjà en direct, équivaut à `go_live`. Comme toute commande, un retry au même `id` ne rejoue rien.

Préférences : `hotkeys.dump`, `hotkeys.panic` (raccourcis globaux du bureau, facultatifs) et `hotkeys.dump_seconds` (1–600, défaut 5 : durée coupée par le raccourci et proposée par le bouton « Couper »).

Sans sélection explicite, les commandes média ciblent les routes connectées incluses dans le groupe (et, pour `go_live`, `panic` et un délai 0, aussi les routes déconnectées du groupe qui gardent une intention de reprise K1). Chaque résultat de route est vérifiable séparément ; HTTP 200 n'implique pas `success:true`. Un retry avec le même identifiant/contenu ne rejoue pas l'action ; un identifiant réutilisé pour une autre action est refusé. Le cache des 1024 dernières commandes est borné et propre au lancement : ne pas rejouer automatiquement une commande ambiguë après redémarrage.

Une route est `{id,name,platform,local_app,upstream_url,enabled,include_in_group}`. Aucun champ stream key. URL RTMP(S) de serveur sans credentials/query/fragment ni espace en tête ou en fin, sans segment ressemblant à une clé (SEC7, dès 19 caractères : clés YouTube à quatre groupes) ; identité et chemin local uniques. Modification/suppression interdite pendant une session. Une destination `rtmp://` est acceptée mais signalée par `cleartext_transport` (d'après le schéma de l'URL analysée).

### Entrée réseau local (`/api/v1/lan`, K3/C-6)

Quand **Autoriser l'entrée RTMP depuis le réseau local** (`preferences.lan_ingest`) est actif au démarrage du moteur, l'entrée RTMP écoute sur toutes les interfaces IPv4 (`0.0.0.0`) ; l'API, le dock et l'overlay restent sur `127.0.0.1`. Un éditeur OBS non loopback doit publier sur `rtmp://<IP-LAN>:<rtmp_port>/<local_app>~<lan_secret>` avec sa clé de stream habituelle ; sans le bon secret la connexion est refusée (`NetConnection.Connect.Rejected`) avant d'occuper la route. OBS sur la même machine garde l'adresse `rtmp://127.0.0.1:<rtmp_port>/<local_app>`.

`GET /api/v1/lan` (authentifié) :

```json
{"enabled":true,"configured":true,"restart_required":false,"rtmp_port":1935,
 "addresses":[{"ip":"192.168.1.20","interface":"Ethernet"}],
 "routes":[{"id":"twitch","name":"Twitch","platform":"twitch","enabled":true,
   "url":"rtmp://192.168.1.20:1935/twitch~<secret>","urls":["rtmp://192.168.1.20:1935/twitch~<secret>"]}]}
```

- `enabled` : l'écoute LAN est réellement ouverte (état du démarrage) ; `configured` : préférence enregistrée ; `restart_required` : les deux diffèrent (redémarrer le moteur). Tant que `enabled` est faux, `addresses` et `routes` sont vides : aucune URL (donc aucun secret) n'est renvoyée.
- `addresses` : IPv4 privées (RFC 1918) des interfaces actives de cette machine, lues dans la table locale des interfaces (aucun trafic réseau). Sont exclus : loopback, adresses APIPA `169.254.x.x`, adresses publiques ou CGNAT, interfaces point à point (VPN) et adaptateurs virtuels évidents d'après leur nom (`vEthernet`/Hyper-V/WSL, VirtualBox, VMware, Docker, `vmnet*`, `vboxnet*`, `virbr*`, `br-*`, `veth*`). IPv6 n'est jamais proposé : l'écoute LAN est IPv4 seulement. `interface` est le nom de la carte (absent s'il est vide).
- `routes[].urls` suit l'ordre de `addresses` ; `url` est la première (ou `null` sans adresse).

`POST /api/v1/lan/regenerate` (authentifié, corps ignoré) remplace le secret, l'enregistre dans `config.json` puis renvoie la même vue. Les éditeurs LAN (non loopback) admis avec l'ancien secret sont déconnectés immédiatement, avec l'erreur de route `LAN secret regenerated; reconnect with the new URL` (l'intention de délai K1 de la route est conservée pour la reconnexion) ; OBS en loopback n'est jamais coupé. Toute nouvelle connexion LAN doit utiliser la nouvelle URL. La régénération ne change pas `preferences_revision` (le secret est exclu de la révision).

**Admission LAN (SR2/SR3).** Avant tout octet lu, un pair dont l'adresse n'est ni loopback ni privée est fermé aussitôt : RFC 1918 et lien local `169.254.0.0/16` admis ; CGNAT `100.64.0.0/10` (espace partagé d'un FAI ou d'un VPN maillé comme Tailscale), adresses publiques et IPv6 refusés. Une même adresse LAN tient au plus **2** connexions en attente d'admission : la 3ᵉ est fermée aussitôt, et une connexion admise ne compte plus. Ces connexions puisent dans 8 places LAN, distinctes de celles d'OBS en loopback. Un pair LAN a **10 s** au total pour la poignée de main, `connect` et `publish`. Ces refus sont journalisés comme les refus de secret (une entrée par adresse et par minute) avec leur raison : `too many simultaneous connections from this address`, `not a private network address`.

**Limite (SR1).** RTMP n'est pas chiffré : le flux LAN et le secret (dans l'application de `connect`) circulent en clair et peuvent être lus puis rejoués par une machine du même réseau. N'activez l'entrée LAN que sur un réseau privé de confiance. Il n'y a pas d'entrée RTMPS. OBS en loopback publie sans secret : un tunnel local (ngrok, cloudflared…) vers le port RTMP l'exposerait à Internet sans secret ; n'en créez pas.

Le secret n'apparaît ni dans `status`, ni dans les événements SSE, ni dans les réponses de `commands`, `preferences` ou `diagnostics`, ni dans `overlay-status`, ni dans les journaux. Un refus LAN est journalisé (adresse de l'éditeur, jamais l'application demandée) au plus une fois par adresse et par minute ; l'entrée suivante indique combien de refus ont été regroupés.

**Journal des éditeurs non admis (SF1/SF2).** Toute session d'éditeur (loopback ou LAN) terminée avant admission est journalisée en `warning` : `Publisher <adresse> not admitted: <raison>`, au plus une fois par adresse, raison et minute (l'entrée suivante compte les tentatives regroupées). Raisons : `Unknown local application`, `Local route is disabled: <nom de route>`, poignée de main ou mise en place en échec ou expirée, route déjà tenue par un autre éditeur. L'application envoyée n'est jamais journalisée (elle peut porter le secret LAN) ; le refus de secret LAN garde son entrée propre. Pool de connexions plein : `Publisher refused: too many simultaneous connections (loopback|LAN)`, une entrée par pool et par minute.

**Historique (SF3/SF4).** Une écriture ou lecture disque d'historique en échec garde sa cause (`<ErrorKind>: <message>`, jamais un chemin) dans l'erreur de route et le journal. Une panique du thread d'écriture, un anneau encore utilisé ou une fermeture de plus de 10 s à l'arrêt, ou un fichier d'anneau non supprimable sont journalisés (`warning`/`error`). Au démarrage, les anneaux abandonnés non supprimables ne bloquent plus le moteur : `N abandoned history ring file(s) (X MiB) could not be removed…` en `warning`.

### Serveurs Twitch (`POST /api/v1/twitch/ingests`, C-7)

Le moteur n'émet aucune requête sortante au démarrage, sur `status`, les événements SSE ou en arrière-plan. Ce POST authentifié (corps ignoré, déclenché par le bouton « Choisir un serveur Twitch ») fait un unique `GET https://ingest.twitch.tv/ingests` : TLS avec certificats vérifiés (racines `webpki-roots`), `User-Agent: Open-Delay`, aucun cookie, jeton, clé ni donnée de l'utilisateur ; 6 s au total (connexion, TLS, réponse) ; réponse bornée à 256 Kio (`Transfer-Encoding: chunked` ou `Content-Length`, encodage `identity` seulement). Le résultat est gardé **en mémoire** 5 minutes (`cached:true`) ; un échec n'est jamais mis en cache.

```json
{"source":"https://ingest.twitch.tv/ingests","cached":false,"ingests":[
  {"name":"Default","url_template":"rtmps://ingest.global-contribute.live-video.net/app/{stream_key}","rtmps_url":"rtmps://ingest.global-contribute.live-video.net/app","priority":0,"default":false}]}
```

- `url_template` : modèle `rtmps://` de Twitch (`url_template_secure`). Depuis SR5, un serveur publié seulement en `url_template` (`rtmp://`, clé de stream en clair) est écarté, sans repli ; `rtmps_url` : ce modèle sans `/{stream_key}`, à mettre dans `upstream_url` (la clé reste dans OBS).
- Chaque `rtmps_url` passe la validation de route (`rtmp`/`rtmps`, hôte, sans identifiants ni requête, contrôle SEC7 des segments ressemblant à une clé) ; les serveurs non conformes, sans `/{stream_key}` final ou `availability: 0` sont écartés. Tri par `priority` croissante (ordre que Twitch calcule pour le réseau appelant) ; le premier est présenté comme recommandé. Aucune mesure de latence n'est faite.
- Erreurs (`reason`) : `twitch_unreachable` (502, DNS/connexion/TLS), `twitch_timeout` (504), `twitch_http_error` (502, statut Twitch ≠ 200), `twitch_response_too_large` (502), `twitch_invalid_response` (502, JSON illisible ou aucun serveur valide).

### Ressources du moteur (`GET /api/v1/metrics`, C-8)

Mesuré à chaque appel, rien en tâche de fond ni dans le SSE ; le tableau de bord l'interroge toutes les 2 s tant que la page est visible.

```json
{"process":{"cpu_percent":0.3,"cpu_window_ms":10007,"logical_cores":16,"working_set_bytes":14680064},
 "history":{"used_bytes":1288490189,"capacity_bytes":2147483648,"write_queue_bytes":0,"write_queue_limit_bytes":67108864}}
```

- `process` : processus qui exécute le moteur — le processus de l'application de bureau (Tauri, le moteur y tourne en interne) ou `open-delay-service` en mode headless. `cpu_percent` : part de **toute la machine** (comme le Gestionnaire des tâches : temps CPU du processus ÷ (durée × `logical_cores`) × 100), moyenne glissante sur les ~10 dernières secondes d'appels ; `null` tant que deux mesures ne sont pas espacées d'au moins 250 ms. `working_set_bytes` : mémoire de travail (Windows `GetProcessMemoryInfo`). `process` vaut `null` si le système ne fournit pas la mesure (hors Windows actuellement).
- `history` : octets occupés / capacité de l'historique disque, et octets média en attente d'écriture / plafond de la file ; `null` si l'historique est indisponible.

### Identité d'instance

`instance_id` (32 caractères hexadécimaux) identifie un moteur démarré : il change à chaque démarrage, y compris un redémarrage dans la même application, sur le même port et avec le même PID (`runtime.json` identique), et reste stable pendant toute la vie de ce moteur. Il est renvoyé par `health` (public, sans jeton), `session`, `status` et chaque événement SSE `status`. Il est dérivé à sens unique du jeton de session et ne permet pas de le retrouver.

Un client mémorise l'`instance_id` de sa session. S'il voit une autre valeur, reçoit un `401`, ou si le flux SSE est fermé par le moteur, il abandonne le jeton, les capacités et l'état affiché (la séquence d'un nouveau moteur repart de zéro), ouvre une nouvelle session puis relit statut et capacités. Le plugin Stream Deck applique cette règle : il ne présente jamais un jeton refusé ou une session close à la nouvelle instance.

### Révisions de configuration

`status` (et chaque événement SSE) porte `routes_revision` et `preferences_revision` : une empreinte hexadécimale du contenu courant des routes et des préférences (secret LAN exclu). Deux contenus identiques donnent la même révision, quel que soit le client ou la commande (`set_mode`) qui les a modifiés. `GET /api/v1/routes` et les réponses d'écriture des routes renvoient la même valeur dans `revision` : un client recharge sa liste dès que `status.routes_revision` diffère de la révision lue, y compris quand seuls `local_app` ou `upstream_url` ont changé.

`GET /api/v1/preferences` renvoie la révision dans l'en-tête `ETag` (`"<revision>"`, exposé en CORS). Un `POST /api/v1/preferences` accompagné de `If-Match: "<revision>"` (ou, à défaut, d'un champ `"revision"` dans le corps) n'est appliqué que si les préférences n'ont pas changé depuis cette lecture ; sinon le moteur répond `409` `{success:false,reason:"preferences_conflict",revision,message}` sans rien écrire. Le client relit alors les préférences, réapplique uniquement les champs que l'utilisateur a modifiés et réessaie. Sans `If-Match` ni `revision` (ou avec `If-Match: *`), l'écriture reste inconditionnelle, comme pour les clients antérieurs et le plugin Stream Deck. Une révision vide (`If-Match: ""`, `"revision":""`) est comparée comme les autres (donc `409`) ; un champ `revision` qui n'est pas une chaîne (`null` compris) est refusé `400` `invalid_body`.

Les préférences de ports peuvent différer des ports effectivement liés tant que le redémarrage demandé n'a pas eu lieu. Utiliser toujours `status.endpoints` pour générer les URLs OBS. Les sauvegardes échouées ne modifient pas l'état en mémoire.

`effective_delay_ms` mesure le délai volontaire réellement appliqué : il ne passe au-dessus de 0 que lorsqu'une bascule différée est acquittée (jamais la latence d'une sortie encore en direct pendant `building_delay`) ; `actual_latency_ms` par route mesure séparément l'écart entre source reçue et média envoyé. Une consigne n'est jamais un acquittement de bascule. L'interface rejette les réponses de forme invalide et masque un overlay dont l'état ne peut plus être rafraîchi.

### Codecs acceptés (`diagnostics.capabilities`)

`capabilities` vaut `{h264_aac:true, enhanced_rtmp:true, enhanced_video:["avc1","hvc1","av01","vp09"], enhanced_audio:["mp4a","Opus","fLaC","ac-3","ec-3",".mp3"], multitrack:true, aggregate:true, dump:true, panic:true, updates:"desktop_only"}`. Le média est relayé tel quel, octet pour octet, sans transcodage :

- vidéo H.264 FLV classique et Enhanced RTMP v1/v2 (Veovera) : `avc1` (H.264), `hvc1` (HEVC), `av01` (AV1), `vp09` (VP9) ; ModEx (dont `TimestampOffsetNano`) analysé et relayé intact ; `Metadata` (colorInfo HDR) conservé et renvoyé à chaque reprise ; `SequenceEnd` et trames de commande relayés dans l'ordre ;
- audio : AAC FLV classique et Enhanced RTMP v2 (ExHeader, SoundFormat 9) `mp4a` (AAC), `Opus`, `fLaC`, `ac-3`, `ec-3`, `.mp3` : `SequenceStart`, `CodedFrames`, `SequenceEnd`, `MultichannelConfig`, ModEx ;
- multipiste E-RTMP (`Multitrack` vidéo et audio : `OneTrack`, `ManyTracks`, `ManyTracksManyCodecs`, `trackId`) relayé intégralement, y compris Twitch Enhanced Broadcasting (piste 0 classique, rendus supplémentaires et piste audio VOD en `OneTrack` avec leur `trackId`). Un message contenant plusieurs pistes n'est jamais découpé. Les seeks et retours au direct s'ancrent sur les keyframes de la piste vidéo de référence : `trackId` 0 (piste par défaut de la spécification, piste principale d'OBS), sinon le plus petit `trackId` vidéo configuré ; une piste de plus petit `trackId` configurée plus tard ne rend pas inutilisables les keyframes déjà indexées (les pistes du message d'ancrage doivent être configurées) ; un message multipiste qui répète un `trackId` ou porte plus de 16 pistes est refusé ; chaque reprise renvoie les configurations de toutes les pistes avec un décalage temporel commun, et une autre piste vidéo ne reprend qu'à sa propre keyframe ;
- messages RTMP agrégés (type 22) : dépaquetés en sous-messages FLV (horodatage relatif au premier) puis traités un par un ; un agrégat malformé (tronqué, `PreviousTagSize` faux, type interdit) arrête la route avec « Malformed RTMP aggregate message » ; un agrégat de plus de 8 Mio est refusé avant découpe (« Media packet exceeds the bounded packet budget ») ; un agrégat de plus de 1024 sous-messages arrête la route avec « RTMP aggregate message carries more than 1024 sub-messages » ;
- bornes par session de route : au plus 16 `trackId` distincts par type de message (audio, vidéo ; OBS en emploie au plus 5 vidéo et 6 audio), sinon « Too many media tracks: at most 16 audio and 16 video tracks per route » ; au plus 8 Mio de configurations et métadonnées retenues (toutes pistes et versions confondues, 1 Mio par message), sinon « Codec context budget exceeded: at most 8 MiB of codec configuration and metadata per route ». Ces deux fautes arrêtent la route concernée seulement ;
- changement de configuration codec en cours de flux (nouvel en-tête AVC/AAC ou `SequenceStart`) : accepté et relayé à sa place dans le flux, donc avant la keyframe qui l'utilise. Chaque version est conservée avec sa position dans l'historique : une reprise renvoie la configuration valide à la keyframe de reprise, pas la dernière reçue.

Le `connect` de l'éditeur (`fourCcList`, `videoFourCcInfoMap`, `audioFourCcInfoMap`, `capsEx`) est relayé à la plateforme, restreint aux codecs ci-dessus et à `capsEx` Multitrack/ModEx/TimestampNanoOffset ; un codec non déclaré est déduit des séquences de démarrage reçues (toutes pistes) et des trames codées reçues (codecs audio auto-descriptifs sans `SequenceStart` : `Opus`, `ac-3`, `ec-3`, `.mp3`), sans écraser les drapeaux déclarés par l'éditeur et `capsEx` Multitrack d'un message multipiste reçu (OBS n'annonce rien dans son `connect`). Un codec apparu après la connexion à la plateforme provoque une reconnexion qui l'annonce. `capsEx` Reconnect n'est jamais relayé : le moteur n'exécute pas `NetConnection.Connect.ReconnectRequest` ; une plateforme en maintenance coupe la connexion et la reconnexion habituelle (délai protégé) prend le relais. Sont refusés avec un message explicite (erreur de route) : FourCC non listé (cité dans le message), `AvMultitrackType` réservé, `MPEG2TSSequenceStart`, audio FLV autre qu'AAC.

### Diagnostic du flux OBS (`routes[].warnings`)

Chaque `RouteStatus` porte `warnings` : liste des diagnostics mesurés en direct sur le flux reçu de la route, recalculés à chaque relevé de progression (100 ms). Toujours vide pour une route déconnectée ; elle disparaît à la déconnexion et repart de zéro à chaque session. Un changement de la liste incrémente `sequence` (donc un événement SSE) ; une liste inchangée n'en produit aucun. Les avertissements n'agissent jamais sur le délai, l'état (`state`, `effective_mode`) ni les commandes. Un client antérieur peut ignorer le champ ; un client doit tolérer son absence (moteurs antérieurs) et des codes ou sévérités inconnus.

Élément : `{code, severity, detail, params}`. `severity` vaut `info` (compatible, à savoir), `warning` (la plateforme peut dégrader ou ignorer le réglage) ou `error` (refus ou coupure probable). `detail` est un résumé anglais ; l'interface traduit à partir de `code` et `params`. Tri : plus grave d'abord.

| `code` | Déclencheur | `params` |
|---|---|---|
| `keyframe_interval` | Plus grand des 3 derniers intervalles entre keyframes de la piste vidéo de référence (ou attente en cours) > recommandé + 100 ms → `warning`, > maximum + 100 ms → `error` ; intervalles irréguliers (écart > 1 s et ×1,5) → `info`. Route `custom` : `info` seulement au-delà de 4 s (granularité du délai et des bascules) | `interval_ms`, `recommended_ms`, `max_ms`, `irregular` |
| `b_frames` | Décalage de composition (CTS) non nul vu en vidéo, vers une plateforme qui demande un réglage faible latence (Kick) → `info` | — |
| `codec_unsupported_by_platform` | Codec vu (vidéo ou audio, toutes pistes) absent de la liste de la plateforme → `error` (`warning` si la liste n'est pas officielle : TikTok). Ignoré en session multipiste vers Twitch seulement (Enhanced Broadcasting, réglages négociés avec la plateforme ; idem pour les trois limites suivantes) | `track` (`video`/`audio`), `codec` (FourCC : `hvc1`, `av01`, `Opus`…) |
| `resolution_platform_limit` | `onMetaData` width×height au-delà de la limite (orientation libre) → `warning` | `width`, `height`, `max_width`, `max_height` |
| `fps_platform_limit` | `onMetaData` framerate > maximum → `warning` | `fps`, `max_fps` |
| `bitrate_platform_limit` | `videodatarate` annoncé > maximum, sinon (annonce absente ou inférieure : VBR/CQP) débit vidéo mesuré (moyenne glissante 5 s, horloge source) > 1,1 × maximum → `warning` | `kbps`, `max_kbps`, `source` (`declared`/`measured`) |
| `bitrate_spike` | Débit total mesuré sur 5 s > 1,5 × `videodatarate + audiodatarate` annoncés ; affiché 10 s après le dernier dépassement, avec le débit annoncé au moment du pic ; un pic expiré n'est pas repris dans le suivant → `warning` (toutes plateformes) | `peak_kbps`, `declared_kbps` |
| `audio_sample_rate` | `audiosamplerate` annoncé hors 44,1/48 kHz → `info` | `sample_rate` |
| `metadata_unreadable` | Message `onMetaData` indécodable ou sans objet de propriétés, ou message de données AMF0 indécodable avant tout `onMetaData` lisible (un message annexe indécodable, `onCuePoint`…, n'invalide pas un `onMetaData` déjà lu) → `info` (« diagnostics de débit indisponibles » : débit annoncé, résolution et fréquence inconnus ; le flux est relayé normalement). Effacé par le prochain `onMetaData` lisible. Un flux sans `onMetaData` ne le déclenche pas : le débit mesuré reste vérifié | — |

Les limites par plateforme (`twitch`, `youtube`, `kick`, `tiktok`, `restream` ; `custom` et plateformes inconnues : aucune limite de plateforme) sont une table datée dans `crates/service/src/diagnostics.rs` (`PLATFORM_LIMITS`, `LIMITS_REVIEWED`), avec leurs sources.

## Overlay piloté (0.2)

- `GET /api/v1/overlay-control` : configuration, révision, activité récente de la source et test courant ; token requis.
- `POST /api/v1/overlay-control` : configuration OverlayConfig complète, validée et enregistrée avant activation ; token requis. Un `overlay.json` illisible ou invalide au démarrage n'empêche pas le moteur de démarrer : il est déplacé (`overlay.json.bad-<id>`), l'overlay reprend ses réglages par défaut et un avertissement est ajouté aux diagnostics.
- `POST /api/v1/overlay-test` : `{ "state": "live" | "building" | "delayed" | "stop", "delay_ms": 15000 }` ; test visuel borné à 5 secondes, sans commandes média ; token requis.
- `GET /api/v1/overlay-status?viewer=<uuid>` : statut public expurgé, configuration, révision et test visuel. Le heartbeat indique une source active récemment, sans certifier qu’OBS diffuse cette scène.

La source `/overlay?managed=true` reçoit styles et tests du moteur. Les URLs autonomes avec paramètres conservent leur comportement sans adopter les tests pilotés.

## Mises à jour natives

Le service HTTP ne télécharge ni n’installe les mises à jour. Le shell Windows expose les commandes Tauri `update_status`, `check_update`, `install_update` et l’événement `update-status`. Aucun URL/paquet fourni par l’UI n’est accepté. La version candidate reste dans l’état natif après vérification du manifeste HTTPS ; le paquet est vérifié cryptographiquement avant installation. Toute route connectée bloque l’installation ; le contrôle est refait après téléchargement, avant l’arrêt propre du moteur. Les échecs de la mise à jour elle-même restent dans le champ `error` de l'état ; les refus des commandes `update_status`, `check_update` et `install_update` sont des objets `{code, message}` (voir tableau ci-dessous). Si l'installation échoue, le moteur redémarre sur les mêmes ports avec un nouvel `instance_id`.

`desktop_status` et `desktop-status` rendent visibles les erreurs de raccourcis/démarrage Windows. Leur charge utile est `{errors, problems}` : `problems` liste des diagnostics `{code, message, subject?}` dont le `code` est stable et traduit par l'interface ; `errors` garde le texte anglais pour les fenêtres antérieures. `apply_desktop_preferences` renvoie la même forme. Les commandes natives `service_info`, `desktop_status`, `retry_service` et `apply_desktop_preferences` rejettent avec un objet `{code, message}`.

| Code | Sens |
|---|---|
| `shortcut_unavailable` | Raccourci global refusé par le système (`subject` = raccourci) |
| `shortcut_reset_failed` | Impossible de retirer les anciens raccourcis |
| `startup_registration_failed` | Lancement avec Windows non modifiable |
| `configuration_recovered` | Configuration invalide au démarrage, valeurs sûres restaurées |
| `engine_unavailable` | Moteur local arrêté ou impossible à démarrer |
| `stream_active` | Redémarrage du moteur refusé pendant un stream |
| `update_in_progress` | Installation de mise à jour en cours |
| `desktop_state_unavailable` | État natif inaccessible ; redémarrer l'application |
| `update_busy` | Une vérification ou installation de mise à jour est déjà en cours |
| `updater_state_unavailable` | État du module de mise à jour inaccessible |
| `update_notification_failed` | L'événement `update-status` n'a pas pu être émis vers la fenêtre |

Les résultats des raccourcis et du tray sont transmis par `command-result`, y compris les refus.

`controller_unavailable` n'est plus émis depuis RR11 (verrou du contrôleur récupéré même empoisonné) ; l'interface le traduit encore pour un bureau antérieur.
