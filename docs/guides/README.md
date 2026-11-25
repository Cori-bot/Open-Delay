# Guides Open-Delay

Guides pas à pas pour relier votre logiciel de streaming à Open-Delay et résoudre les problèmes courants. Ils décrivent uniquement ce que fait la version actuelle (0.2.x, H.264/AAC).

| Guide | Contenu | Statut |
|---|---|---|
| [OBS Studio](obs-studio.md) | Sortie vers le moteur local, réglages d'encodage recommandés, dock navigateur, source overlay | Procédure de référence |
| [Streamlabs Desktop](streamlabs.md) | Serveur de streaming personnalisé vers le moteur local | Libellés Streamlabs à confirmer |
| [Aitum Vertical](aitum-vertical.md) | Sortie verticale vers une route Open-Delay distincte | **Non qualifié** : procédure à tester |
| [Stream Deck](stream-deck.md) | Installation du plugin, actions, affichage des touches | Matériel réel à valider |
| [Dépannage](depannage.md) | Symptôme → cause → action | — |

## Avant de commencer

- Open-Delay se place entre votre logiciel et la plateforme : `OBS → rtmp://127.0.0.1:<port>/<chemin> → Open-Delay → serveur de la plateforme`.
- Votre **clé de stream reste dans OBS ou Streamlabs**. Dans Open-Delay, vous ne renseignez que l'adresse du serveur de destination.
- Une route = une sortie de votre logiciel. Open-Delay ne duplique pas une entrée vers plusieurs destinations.
- Un délai ne remplace pas un bouton d'arrêt d'urgence. Testez votre sortie avant un stream public et vérifiez toujours le **délai effectif** dans la régie.

## Libellés utilisés

Les libellés Open-Delay sont ceux de l'interface (français, puis anglais entre parenthèses). Les libellés OBS ont été relevés dans les fichiers de traduction officiels d'OBS Studio 31.1 ; ils peuvent varier légèrement selon votre version et votre langue.

## Prévu (pas encore disponible)

Enhanced RTMP (HEVC, AV1, vidéo multipiste), fonction Dump, diagnostic automatique des réglages OBS, URL LAN copiable, sélection du serveur d'ingest Twitch, indicateurs CPU/RAM. Ces fonctions ne sont pas présentes dans la version actuelle.
