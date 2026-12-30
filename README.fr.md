<div align="center">

<img src="ui/public/brand/open-delay-mark.svg" alt="Open-Delay" width="96" height="96">

# Open-Delay

**Un délai de stream gratuit et local pour Windows. Sans compte, sans activation, sans cloud.**

[![Release](https://img.shields.io/github/v/release/Cori-bot/Open-Delay?style=flat-square)](https://github.com/Cori-bot/Open-Delay/releases/latest)
[![Checks](https://img.shields.io/github/actions/workflow/status/Cori-bot/Open-Delay/checks.yml?branch=main&label=checks&style=flat-square)](https://github.com/Cori-bot/Open-Delay/actions/workflows/checks.yml)
[![Licence](https://img.shields.io/badge/licence-source%20disponible-blue?style=flat-square)](LICENSE)
![Plateforme](https://img.shields.io/badge/plateforme-Windows%2010%2F11%20x64-0078D4?style=flat-square)

[Télécharger](https://github.com/Cori-bot/Open-Delay/releases/latest) ·
[Démarrage rapide](#démarrage-rapide) ·
[Guides](docs/guides/obs-studio.md) ·
[API](docs/API.md) ·
[Confidentialité (EN)](PRIVACY.md) ·
[Vérifications manuelles](walkthrough.md) ·
[Contribuer](CONTRIBUTING.md) ·
[English](README.md)

</div>

---

Open-Delay se place entre votre encodeur (OBS Studio, Streamlabs) et Twitch, YouTube, Kick ou tout serveur RTMP. Il retient votre stream de 0 à 600 secondes pour couper ou écarter ce qui ne doit jamais atteindre vos spectateurs. Le média est relayé tel quel, sans transcodage.

> Les guides détaillés dans `docs/guides/` sont en anglais.

## Fonctionnalités

- **Deux modes de délai** : *Instant* (historique préparé, bascule immédiate) ou *Overlay* (le direct continue pendant la construction du délai).
- **Couper et Panique** : *Couper* retire les N prochaines secondes du différé, jamais diffusées. *Panique* revient au direct sans émettre aucun paquet différé.
- **Routes et miroirs** : routes OBS indépendantes, chacune avec une destination principale et jusqu’à sept miroirs isolés. Une destination en panne n’affecte pas les autres.
- **Reconnexions protégées** : si l'encodeur se reconnecte avec un délai actif, le délai est reconstruit, sans retour silencieux au direct.
- **Codecs inchangés** : H.264/AAC, Enhanced RTMP (HEVC, AV1, VP9, Opus, FLAC, AC-3, E-AC-3, MP3), multipiste.
- **Configuration et diagnostics OBS** : découverte locale des services et du serveur du profil actif, sondes de latence RTMP(S) sur clic, détection du drapeau bandwidthtest, avertissements live sur GOP, codec, résolution, FPS et débit.
- **OBS sur un autre PC** : entrée réseau local facultative, protégée par un secret propre au PC.
- **Intégrations** : dock OBS, overlay navigateur avec éditeur, raccourcis globaux, plugin Stream Deck.
- **Confidentialité** : la clé principale reste dans OBS. Les clés des miroirs utilisent le Gestionnaire d’identifiants Windows par défaut ou la RAM pour la session du moteur. La découverte OBS est locale ; liste Twitch et sondes publiques ne partent que sur demande.
- **Récupération et diagnostic** : vidage du différé après un arrêt OBS confirmé, alertes d’incident facultatives, journaux rotatifs expurgés, rapport de support et résumé du dernier stream.
- **Interface** en français et en anglais.

## Téléchargement

Installateur Windows x64 dans la [dernière release](https://github.com/Cori-bot/Open-Delay/releases/latest), avec `.sig`, `latest.json` et `SHA256SUMS.txt`. L'application vérifie les mises à jour (Paramètres → Mises à jour) et les installe à la demande.

## Démarrage rapide

1. **Ouvrez Open-Delay** et suivez l'assistant : OBS Studio, plateforme, URL du serveur (sans clé de stream). Copiez l'adresse locale `rtmp://127.0.0.1:<port>/<chemin>`.
2. **Dans OBS** : Paramètres → Stream → Service *Personnalisé...*. Collez l'adresse dans *Serveur*, gardez votre *Clé de stream*. Intervalle d'images clés : 2 s. Laissez le *Retard du stream* d'OBS désactivé.
3. **Démarrez le stream**, choisissez Instant ou Overlay, un préréglage (15, 30, 60 s) ou un délai personnalisé, puis vérifiez le **délai effectif**.

## Intégrations

- **Dock OBS** : `http://127.0.0.1:<port>/dock` dans *Docks → Docks Internet personnalisés*.
- **Overlay** : l'URL se terminant par `/overlay?managed=true` en source Navigateur 1920×1080 (facultatif).
- **Stream Deck** : six actions, Stream Deck 7.1+ ([détails](integrations/streamdeck/README.md)).
- **Raccourcis globaux** : six actions configurables dans Paramètres → Raccourcis. Le hook Windows bas niveau facultatif peut aider dans certains jeux plein écran ; les applications élevées et anti-cheats peuvent encore le bloquer. F13–F24 peuvent être attribuées seules.
- **API locale** : [docs/API.md](docs/API.md).

## FAQ

**Windows affiche « Windows a protégé votre ordinateur ».** L'installateur n'a pas de certificat d'éditeur payant. Vérifiez l'empreinte avec `SHA256SUMS.txt`, puis **Informations complémentaires → Exécuter quand même**.

**Est-ce validé avec un vrai OBS et de vraies plateformes ?** Le relais est testé sur un banc FFmpeg synthétique. Twitch Enhanced Broadcasting, les essais longs, Streamlabs, Aitum Vertical et un Stream Deck physique ne sont pas encore qualifiés. Testez en privé avant un direct public.

**Puis-je envoyer une sortie OBS vers plusieurs plateformes ?** Oui. Chaque route possède une destination principale et jusqu’à sept miroirs. Connexions et files sont indépendantes ; une panne ne coupe pas les autres. Par défaut, les clés miroir sont enregistrées dans le Gestionnaire d’identifiants Windows ; l’option session uniquement les garde en mémoire. La clé principale OBS reste dans OBS.

**La découverte des serveurs contacte-t-elle Internet ?** La lecture du catalogue OBS et du profil est locale. La liste Twitch est chargée sur demande. Une sonde de latence ouvre des connexions TCP/TLS et un handshake RTMP bornés vers les serveurs publics sélectionnés ; elle ne s’authentifie pas, ne publie pas et ne mesure pas le débit du stream. Le drapeau OBS `?bandwidthtest=true` est détecté puis relayé tel quel ; il ne lance pas de test de débit.

**Que fait le vidage (Drain) ?** Activé par défaut, il envoie la fin du différé à 1× après un arrêt OBS confirmé, avec une échéance bornée. Une déconnexion ambiguë ne déclenche pas le vidage. Panique peut interrompre ce vidage immédiatement.

**Où sont mes données ?** Réglages, URL de destinations, journaux rotatifs et résumé du dernier stream sont dans `%LOCALAPPDATA%/Open-Delay/`. `config.json` ne contient aucune clé de stream. Les clés des miroirs utilisent le Gestionnaire d’identifiants Windows par défaut, ou la mémoire pour la session. L’historique média temporaire est supprimé à la fermeture propre. Paramètres → Données exporte réglages, destinations et overlay sans clés ni secret LAN ; la réinitialisation efface réglages et identifiants miroir.

**Si le délai ne peut plus être soutenu ?** La sortie s'arrête avec une erreur explicite, jamais de retour silencieux au direct.

**Limite connue.** Un flux HEVC à GOP ouvert n'est pas décodable juste après une coupe : préférez H.264.

## Compiler

Windows x64, outils C++ Visual Studio, WebView2, Rust 1.93+, Node.js 24+.

```powershell
npm --prefix ui ci
npm --prefix ui run build
cargo test --workspace
cargo install tauri-cli --version 2.12.3 --locked
cd desktop
cargo tauri build --bundles nsis
```

Architecture, commandes complètes et publication : [README.md](README.md#architecture), [CLAUDE.md](CLAUDE.md), [docs/RELEASING.md](docs/RELEASING.md).

## Contribuer et licence

[CONTRIBUTING.md](CONTRIBUTING.md) · [SECURITY.md](SECURITY.md).

[Open-Delay Source-Available License 1.0](LICENSE) : utilisation, modification, forks et redistribution gratuits, y compris pour un streamer monétisé ; vente du logiciel ou accès payant à ses fonctions interdits. **Source disponible**, pas open source OSI. Composants tiers : [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).
