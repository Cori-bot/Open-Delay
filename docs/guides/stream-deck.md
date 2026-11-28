# Stream Deck

Piloter le délai depuis un Elgato Stream Deck avec le plugin Open-Delay.

Prérequis : Stream Deck 7.1 ou supérieur, Windows 10 ou supérieur. Le runtime Node.js 24 est fourni par Stream Deck. Le plugin est testé contre un vrai moteur Open-Delay, mais l'interaction avec un appareil Stream Deck réel reste à valider.

## 1. Installer le plugin

1. Récupérez le paquet `Open-Delay_<VERSION>.streamDeckPlugin` publié avec la version (`npm run pack` le génère sous le nom `dev.opendelay.streamDeckPlugin` : voir [integrations/streamdeck](../../integrations/streamdeck/README.md)).
2. Ouvrez ce fichier : Stream Deck propose l'installation. Acceptez.
3. Les actions apparaissent dans la catégorie **Open-Delay**.

## 2. Associer le moteur

1. Démarrez Open-Delay **avant** d'utiliser les touches.
2. Le plugin trouve seul le moteur et ses ports via `%LOCALAPPDATA%/Open-Delay/runtime.json`, y compris après un changement automatique de port. Aucun port fixe, aucune clé de stream à saisir.
3. Un moteur lancé avec un dossier de données personnalisé (`--data-dir`) n'est pas découvert automatiquement.
4. Les touches se mettent à jour par le flux d'événements du moteur ; si ce flux est coupé, le plugin interroge le moteur toutes les 500 ms jusqu'à son rétablissement.

### Redémarrage du moteur (identifiant d'instance)

Chaque démarrage du moteur a un nouvel identifiant d'instance (`instance_id`), même sur le même port et avec le même processus. Quand le plugin voit un autre identifiant, reçoit un refus de jeton ou trouve un autre processus dans `runtime.json`, il oublie la session, l'état affiché et les capacités du moteur précédent, puis ouvre une nouvelle session. Pendant ce temps, les touches affichent `...` : un état de l'ancien moteur n'est jamais présenté comme actuel. Aucune action de votre part n'est nécessaire.

## 3. Actions

Libellés de l'application Stream Deck (en anglais dans le manifeste du plugin) :

| Action | Effet | Réglages de la touche |
|---|---|---|
| **Set Delay** | Prépare puis applique un délai ; 0 revient au direct | **Delay / Délai** (secondes, 0–600), **Route ID** |
| **Go Live** | Annule une préparation et revient au direct | **Route ID** |
| **Toggle Delay** | Alterne entre le délai choisi et le direct | **Delay / Délai**, **Route ID** |
| **Status** | Affiche l'état réel de la route, sans rien modifier | **Route ID** |
| **Dump** | Coupe les N prochaines secondes du différé : ce contenu n'est jamais diffusé | **Dump / Saut** (secondes, 1–600, 5 par défaut), **Route ID** |
| **Panic** | Revient au direct immédiatement, sans émettre aucun contenu différé pendant l'attente de l'image clé | **Route ID** |

- **Route ID** vide : l'action vise les routes connectées incluses dans les commandes du groupe (**Inclure dans les commandes du groupe** dans Open-Delay). Sinon, saisissez l'identifiant de la route (par exemple `twitch`, `youtube`, `kick`).
- Toutes les actions sauf Status sont utilisables dans les Multi Actions.
- **Dump** arrondit la coupe à l'image clé suivante : la coupe réelle peut dépasser N d'un intervalle d'images clés. Il reste toujours au moins 1 s de délai. La commande est refusée si aucun délai n'est actif, si une bascule est en cours, si la route est en reconnexion ou dégradée, ou si N atteint le délai effectif (utilisez alors **Panic**). Après un Dump en mode Instant, le délai reste réduit : renvoyez **Set Delay** pour le remonter. En mode Overlay, le délai d'origine est reconstruit derrière l'overlay.
- **Panic** gèle la sortie jusqu'à la prochaine image clé du direct. Si aucune n'arrive dans la borne (2 × l'intervalle d'images clés mesuré, entre 2 et 10 s), la sortie s'arrête avec une erreur explicite. Sur une sortie déjà en direct, Panic équivaut à Go Live.
- **Go Live**, lui, continue le segment différé jusqu'à l'image clé du direct : pour ne plus rien diffuser du différé, utilisez **Panic**.
- Dump et Panic sont activés seulement si le moteur annonce ces fonctions (`capabilities.dump` / `capabilities.panic`). Sinon la touche affiche `N/A` et n'envoie rien.

La page **Stream Deck** de l'application présente ces actions sur un aperçu interactif. C'est une démonstration locale : elle n'envoie aucune commande et ne détecte pas le matériel.

## 4. Lire les touches

| Titre | Signification |
|---|---|
| `ERR` | Moteur injoignable, réponse illisible, connexion avec le logiciel Stream Deck perdue, ou touche impossible à afficher (cause dans le journal du plugin) |
| `...` | Session en cours d'ouverture, ou nouveau moteur détecté et état pas encore relu |
| `N/A` | Dump ou Panic non pris en charge par ce moteur |
| `?` | Commande partie, mais la réponse vient d'un autre moteur (redémarré entre-temps) : son effet est inconnu. Elle n'est jamais renvoyée automatiquement ; vérifiez l'état avant de réappuyer |
| `OFF` | Moteur joignable, mais aucune route visée n'est connectée |
| `REC` | Reconnexion en cours vers la plateforme |
| `DEG` | Délai dégradé (voir [Dépannage](depannage.md#délai-dégradé)) |
| `N%` (ex. `40%`) | Préparation du délai en cours : remplissage de l'historique, la route la moins avancée fait foi (99 % au plus) |
| `BUILD` | Préparation en cours, pourcentage inconnu |
| `WAIT` | Bascule en cours (attente de l'image clé) |
| `LIVE` | En direct |
| `Ns` (ex. `30s`) | Délai effectif réel de N secondes (le plus court des routes visées) |

Une commande refusée par le moteur affiche l'alerte de Stream Deck (triangle). En cas d'échec de transport, la touche passe à `ERR` et le plugin ne renvoie jamais automatiquement un second Toggle.

## Sources

- Plugin : `integrations/streamdeck/dev.opendelay.sdPlugin/manifest.json`, `bin/client.mjs` (`commandFor`, `buttonState`), `bin/controller.mjs`, `ui/settings.html`.
- Comportement de Dump et Panic : [API](../API.md#dump-et-panic-k6-capabilitiesdump--capabilitiespanic).
- Interface Open-Delay : `ui/src/components/StreamDeckPreview.tsx`.
