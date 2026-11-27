# Streamlabs Desktop

Relier Streamlabs Desktop à Open-Delay. Le principe est identique à OBS : Streamlabs envoie vers l'adresse locale d'Open-Delay, la clé de stream reste dans Streamlabs.

> Les libellés Streamlabs ci-dessous viennent de l'aide publique de Streamlabs (en anglais) et n'ont pas été vérifiés dans une installation récente. Ils peuvent varier selon la version et la langue.

## 1. Préparer la destination dans Open-Delay

1. **Configuration** (*Setup*) → **Ouvrir l'assistant** (*Open setup assistant*).
2. **Logiciel** (*Software*) : **Streamlabs**.
3. **Destination** (*Output*) : **Plateforme** (*Platform*) et **Serveur** (*Server*) de destination, sans clé de stream.
4. **Relier votre sortie** (*Connect your output*) : copiez l'adresse `rtmp://127.0.0.1:<port>/<chemin>`.

## 2. Configurer Streamlabs

1. **Settings → Stream**.
2. Si un compte de plateforme est connecté, utilisez l'option de streaming vers un serveur personnalisé (*custom ingest*) en bas de la page.
3. **Stream Type** : **Custom Streaming Server**.
4. **URL** : l'adresse locale copiée depuis Open-Delay.
5. **Stream key** : votre clé habituelle de la plateforme.
6. Validez (**Done**).

Passer par un serveur personnalisé désactive les intégrations natives de Streamlabs liées à la plateforme (Streamlabs le signale dans son aide).

Désactivez toute option de délai intégrée à Streamlabs. Open-Delay relaie l'Enhanced RTMP et le multipiste, mais ces chemins n'ont été vérifiés que sur un banc FFmpeg synthétique, jamais avec Streamlabs : préférez H.264/AAC sur une seule piste tant que vous ne les avez pas testés.

## 3. Réglages d'encodage

Mêmes recommandations que pour OBS (voir [OBS Studio § 3](obs-studio.md#3-réglages-dencodage-recommandés)) : encodeur H.264, audio AAC, débit **CBR**, **intervalle d'images clés 2 s**, profil high ou main, B-frames par défaut (**0** pour Kick). Dans Streamlabs, ces champs se trouvent dans **Settings → Output**, en mode de sortie avancé.

## 4. Démarrer

Cliquez sur **Go Live** dans Streamlabs, puis vérifiez l'état de la route dans la régie Open-Delay et préparez votre délai (voir [OBS Studio § 4](obs-studio.md#4-démarrer-et-préparer-le-délai)).

Dock et overlay : l'adresse du dock et l'URL d'overlay sont les mêmes que pour OBS. L'overlay s'ajoute comme source navigateur (*Browser Source*) en 1920 × 1080. La prise en charge des docks navigateur personnalisés dans Streamlabs n'a pas été vérifiée.

## Sources

- Aide Streamlabs, « How to stream to a new platform (custom ingest) » : https://streamlabs.com/content-hub/post/how-to-stream-new-platform-custom-ingest (consulté le 25/11/2026, via résultat de recherche).
- Interface Open-Delay : `ui/src/App.tsx`.
