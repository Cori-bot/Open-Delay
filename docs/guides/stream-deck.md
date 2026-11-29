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

## 3. Ce que fait chaque touche

Chaque touche affiche son pictogramme, son nom (en français si Stream Deck est en français ; la liste des actions aussi : Régler le délai, Revenir au direct, Activer/couper le délai, État, Couper, Panique) et, en bas, l'état réel du stream (voir [Lire les touches](#5-lire-les-touches)). Une touche active passe en fond clair.

Rappel : avec un délai de 30 s, vos spectateurs voient ce que vous faisiez il y a 30 s. Les secondes « en attente » sont celles que vous avez déjà jouées et qu'ils n'ont pas encore vues.

### Délai (Set Delay)

- **Quand j'appuie :** le délai réglé sur la touche (15 s par défaut) est demandé.
- **Ce que voient les spectateurs :**
  - *Depuis le direct* : en mode Overlay, l'overlay s'affiche pendant que le délai se construit (autant de secondes que le délai), puis le différé commence. En mode Instant, le délai est appliqué tout de suite à partir de l'historique déjà enregistré (s'il n'y en a pas assez, il se prépare d'abord) : les spectateurs revoient les dernières secondes.
  - *Délai plus long que l'actuel* : en mode Overlay, le supplément se construit derrière l'overlay et rien de déjà vu n'est rediffusé. En mode Instant, il est appliqué tout de suite : les spectateurs revoient les secondes ajoutées.
  - *Délai plus court* : l'image saute en avant de la différence ; ces secondes ne sont jamais diffusées.
- **Quand l'utiliser :** avant une partie, une file d'attente ou tout moment où vous voulez que les spectateurs aient du retard sur vous.
- Réglé à **0**, la touche fait la même chose que **Direct**.

### Direct (Go Live)

- **Quand j'appuie :** retour au direct, en douceur. Annule aussi une préparation de délai en cours.
- **Ce que voient les spectateurs :** le différé continue quelques instants, jusqu'à la prochaine image clé du direct (au plus l'intervalle d'images clés réglé dans OBS, 2 s conseillées), puis l'image saute au direct. Les secondes encore en attente ne sont jamais diffusées.
- **Quand l'utiliser :** fin de partie, retour au chat en temps réel.

### Basculer (Toggle Delay)

- **Quand j'appuie :** si vous êtes en direct, active le délai réglé sur la touche ; si un délai est actif, revient au direct.
- **Ce que voient les spectateurs :** exactement comme **Délai** puis **Direct**.
- **Quand l'utiliser :** une seule touche pour entrer et sortir du différé. Si la touche ne répond pas, vérifiez l'état avant de réappuyer : le plugin ne renvoie jamais un second appui tout seul.

### État (Status)

- **Quand j'appuie :** rien n'est envoyé. La touche ne fait qu'afficher l'état réel : `LIVE`, `30s`, `40%` pendant la préparation, `REC` en reconnexion, etc.
- **Ce que voient les spectateurs :** rien ne change.
- **Quand l'utiliser :** posez-la à côté des autres pour vérifier d'un coup d'œil que le délai est vraiment actif.

### Couper (Dump)

- **Quand j'appuie :** les N prochaines secondes du différé (5 s par défaut, réglable sur la touche) sont supprimées.
- **Ce que voient les spectateurs :** l'image saute en avant de N secondes (arrondi à l'image clé suivante, donc parfois un peu plus). Ce passage n'est jamais diffusé. Vous restez en différé :
  - en mode Instant, le délai baisse de N secondes et reste ainsi (appuyez sur **Délai** pour le remonter) ;
  - en mode Overlay, le délai d'origine se reconstruit ensuite derrière l'overlay.
- **Quand l'utiliser :** retirer un moment précis (information personnelle à l'écran, mauvaise manip) sans quitter le différé.
- **Refusée** (triangle d'alerte) sans délai actif, pendant une bascule ou une reconnexion, ou si N atteint le délai : utilisez alors **Panique**.

### Panique (Panic)

- **Quand j'appuie :** retour immédiat au direct, sans plus rien envoyer du différé.
- **Ce que voient les spectateurs :** le stream se fige (2 à 10 s au plus, le temps de la prochaine image clé du direct), puis le direct reprend. **Tout ce qui attendait dans le différé est abandonné** : avec 30 s de délai, ces 30 s ne seront jamais diffusées, pas même une image.
- **Quand l'utiliser :** urgence, quand rien de ce que vous venez de faire ne doit sortir.
- Différence avec **Direct** : Direct laisse passer encore un court morceau du différé avant de basculer ; Panique ne laisse rien passer.

### Récapitulatif

| Touche | Délai après l'appui | Contenu jamais diffusé | Image chez les spectateurs |
|---|---|---|---|
| Délai (plus long) | Nouveau délai | Aucun | Overlay pendant la construction (Overlay) ou secondes revues (Instant) |
| Délai (plus court) | Nouveau délai | La différence | Saut en avant |
| Direct | 0 | Les secondes en attente | Saut au direct à l'image clé |
| Basculer | Délai réglé ou 0 | Comme Délai ou Direct | Comme Délai ou Direct |
| État | Inchangé | Aucun | Inchangée |
| Couper N s | Délai − N (Instant) ou reconstruit (Overlay) | N secondes | Saut en avant de N s |
| Panique | 0 | Tout le différé en attente | Image figée 2 à 10 s, puis direct |

Dans l'application, les mêmes explications s'affichent en infobulle au survol (ou au focus clavier) des boutons **Revenir au direct**, **Couper** et **Panique**, réunis sur la même rangée de la régie, et la page **Stream Deck** les présente touche par touche.

## 4. Référence des actions

Référence technique. Dans la liste des actions de Stream Deck, les noms sont en anglais (manifeste du plugin) ; sur les touches, le libellé suit la langue de Stream Deck :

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

## 5. Lire les touches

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
