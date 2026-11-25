# Stream Deck

Piloter le délai depuis un Elgato Stream Deck avec le plugin Open-Delay.

Prérequis : Stream Deck 7.1 ou supérieur, Windows 10 ou supérieur. Le runtime Node.js 24 est fourni par Stream Deck. L'interaction avec un appareil réel reste à valider.

## 1. Installer le plugin

1. Récupérez le paquet `dev.opendelay.streamDeckPlugin` fourni avec la version (ou générez-le : voir [integrations/streamdeck](../../integrations/streamdeck/README.md)).
2. Ouvrez ce fichier : Stream Deck propose l'installation. Acceptez.
3. Les actions apparaissent dans la catégorie **Open-Delay**.

## 2. Associer le moteur

1. Démarrez Open-Delay **avant** d'utiliser les touches.
2. Le plugin trouve seul le moteur et ses ports via `%LOCALAPPDATA%/Open-Delay/runtime.json`, y compris après un changement automatique de port. Aucun port fixe, aucune clé de stream à saisir.
3. Un moteur lancé avec un dossier de données personnalisé (`--data-dir`) n'est pas découvert automatiquement.

## 3. Actions

Libellés de l'application Stream Deck (en anglais dans le manifeste du plugin) :

| Action | Effet | Réglages de la touche |
|---|---|---|
| **Set Delay** | Prépare puis applique un délai ; 0 revient au direct | **Delay / Délai** (secondes), **Route ID** |
| **Go Live** | Annule une préparation et revient au direct | **Route ID** |
| **Toggle Delay** | Alterne entre le délai choisi et le direct | **Delay / Délai**, **Route ID** |
| **Status** | Affiche l'état réel de la route, sans rien modifier | **Route ID** |

- **Route ID** vide : l'action vise les routes connectées incluses dans les commandes du groupe (**Inclure dans les commandes du groupe** dans Open-Delay). Sinon, saisissez l'identifiant de la route (par exemple `twitch`, `youtube`, `kick`).
- Set Delay, Go Live et Toggle Delay sont utilisables dans les Multi Actions.
- Go Live ne remplace pas un arrêt d'urgence : vérifiez le retour au direct dans la régie.

La page **Stream Deck** de l'application présente ces actions sur un aperçu interactif. C'est une démonstration locale : elle n'envoie aucune commande et ne détecte pas le matériel.

## 4. Lire les touches

| Titre | Signification |
|---|---|
| `OFF` | Route déconnectée ou moteur indisponible |
| `REC` | Reconnexion en cours |
| `DEG` | Délai dégradé (voir [Dépannage](depannage.md#délai-dégradé)) |
| `BUILD` | Préparation ou transition en cours |
| `LIVE` | En direct |
| `Ns` (ex. `30s`) | Délai effectif réel de N secondes |

Une commande refusée par le moteur affiche l'alerte de Stream Deck (triangle). En cas d'échec de transport, le plugin ne renvoie jamais automatiquement un second Toggle.

Prévu (pas encore disponible) : distinction moteur injoignable / route déconnectée, affichage du pourcentage de préparation, action Dump, mise à jour par événements au lieu du polling.

## Sources

- Plugin : `integrations/streamdeck/README.md`, `integrations/streamdeck/dev.opendelay.sdPlugin/manifest.json`, `ui/settings.html`.
- Interface Open-Delay : `ui/src/components/StreamDeckPreview.tsx`.
