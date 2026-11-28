# Guides Open-Delay

Guides pas à pas pour relier votre logiciel de streaming à Open-Delay et résoudre les problèmes courants. Ils décrivent uniquement ce que fait la version actuelle (0.2.x).

| Guide | Contenu | Statut |
|---|---|---|
| [OBS Studio](obs-studio.md) | Sortie vers le moteur local, réglages d'encodage et limites par plateforme, dock navigateur, source overlay, OBS sur un autre PC | Procédure de référence ; Enhanced Broadcasting non testé avec un vrai OBS |
| [Streamlabs Desktop](streamlabs.md) | Serveur de streaming personnalisé vers le moteur local | Libellés Streamlabs à confirmer |
| [Aitum Vertical](aitum-vertical.md) | Sortie verticale vers une route Open-Delay distincte | **Non qualifié** : procédure à tester |
| [Stream Deck](stream-deck.md) | Installation du plugin, six actions dont Dump et Panic, affichage des touches | Matériel réel à valider |
| [Dépannage](depannage.md) | Symptôme → cause → action | — |

## Avant de commencer

- Open-Delay se place entre votre logiciel et la plateforme : `OBS → rtmp://127.0.0.1:<port>/<chemin> → Open-Delay → serveur de la plateforme`.
- Votre **clé de stream reste dans OBS ou Streamlabs**. Dans Open-Delay, vous ne renseignez que l'adresse du serveur de destination.
- Une route = une sortie de votre logiciel. Open-Delay ne duplique pas une entrée vers plusieurs destinations.
- Un délai ne remplace pas un bouton d'arrêt d'urgence. Testez votre sortie avant un stream public et vérifiez toujours le **délai effectif** dans la régie.

## Libellés utilisés

Les libellés Open-Delay sont ceux de l'interface (français, puis anglais entre parenthèses). Les libellés OBS ont été relevés dans les fichiers de traduction officiels d'OBS Studio 31.1 ; ils peuvent varier légèrement selon votre version et votre langue.

## Limites connues

- Enhanced RTMP et multipiste (dont Twitch Enhanced Broadcasting) sont vérifiés sur un banc FFmpeg synthétique, pas encore avec un vrai OBS.
- Un flux HEVC à GOP ouvert n'est pas décodable juste après une coupe ([Dépannage](depannage.md#image-figée-ou-corrompue-après-une-coupe-hevc)).
- Après une reconnexion d'OBS avec un délai actif, la plateforme ne reçoit rien pendant la reconstruction du délai ([Dépannage](depannage.md#reconnexion-dobs-avec-un-délai-actif)).
- L'installateur n'est pas signé Authenticode ([Dépannage](depannage.md#smartscreen-à-linstallation)).
