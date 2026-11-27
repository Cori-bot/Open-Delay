# Aitum Vertical

> **Statut : non qualifié.** Open-Delay n'a pas encore été testé avec Aitum Vertical. L'écran **Aide** de l'application l'indique : « le format vertical reste à qualifier ». La procédure ci-dessous est à tester sur un stream privé avant tout usage public. Merci de signaler le résultat (réussite ou échec, versions d'OBS, d'Aitum Vertical et d'Open-Delay).

Aitum Vertical ajoute un second canevas vertical à OBS, avec ses propres sorties de streaming. Pour retarder le flux vertical, il faut une **route Open-Delay distincte** de celle du flux horizontal : une route = une sortie.

Libellés Aitum relevés dans la traduction anglaise du plugin (`Aitum/obs-vertical-canvas`, version 1.6.8 du 18/11/2026). Le plugin n'a pas de traduction française.

## Procédure à tester

1. **Open-Delay** : configurez une seconde destination pour la plateforme verticale (par exemple la route **TikTok** ou **Custom RTMP**) : page **Multi-stream** → **Configurer la destination** (*Configure destination*), renseignez le **Serveur de destination** (*Destination server*), cochez **Destination activée** (*Enable destination*), **Enregistrer** (*Save*). Notez son **Chemin RTMP local** (*Local RTMP path*) : l'adresse locale est `rtmp://127.0.0.1:<port>/<chemin>`.
2. **OBS** : ouvrez **Vertical Settings** (dock Aitum Vertical), section **Streaming**.
3. Dans la sortie concernée : **Server** = l'adresse locale de cette route ; **Key** = la clé de la plateforme verticale.
4. Encodage de la sortie verticale : H.264, AAC, intervalle d'images clés 2 s, comme pour OBS (voir [OBS Studio § 3](obs-studio.md#3-réglages-dencodage-recommandés)). Si **Use main OBS settings** est coché, ce sont les réglages de la sortie principale qui s'appliquent.
5. Démarrez la sortie verticale, puis vérifiez dans la régie Open-Delay que **cette** route est connectée et que son délai effectif est correct, indépendamment de la route horizontale.

## Points à vérifier pendant le test

- Les deux routes reçoivent bien des flux séparés (deux sorties dans OBS, deux routes connectées dans Open-Delay).
- Une route inactive ne bloque pas l'autre.
- Si vous utilisez **Aitum Multistream**, Aitum Vertical indique que les sorties verticales se contrôlent depuis les réglages d'Aitum Multistream : faites la même configuration (serveur local + clé) à cet endroit.
- TikTok renouvelle sa clé de stream à chaque diffusion (avertissement du plugin) : mettez-la à jour dans Aitum, jamais dans Open-Delay.
- La vidéo multipiste d'OBS avec Aitum Vertical comme canevas supplémentaire n'a pas été testée avec Open-Delay : préférez une sortie verticale séparée vers sa propre route.

## Sources

- Traduction anglaise d'Aitum Vertical : https://github.com/Aitum/obs-vertical-canvas (`data/locale/en-US.ini`, consulté le 25/11/2026).
- Interface Open-Delay : `ui/src/App.tsx`.
