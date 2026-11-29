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
[Contribuer](CONTRIBUTING.md) ·
[English](README.md)

</div>

---

Open-Delay se place entre votre encodeur (OBS Studio, Streamlabs) et Twitch, YouTube, Kick ou tout serveur RTMP. Il retient votre stream de 0 à 600 secondes pour couper ou écarter ce qui ne doit jamais atteindre vos spectateurs. Le média est relayé tel quel, sans transcodage.

> Les guides détaillés dans `docs/guides/` sont en anglais.

## Fonctionnalités

- **Deux modes de délai** : *Instant* (historique préparé, bascule immédiate) ou *Overlay* (le direct continue pendant la construction du délai).
- **Couper et Panique** : *Couper* retire les N prochaines secondes du différé, jamais diffusées. *Panique* revient au direct sans émettre aucun paquet différé.
- **Multi-routes** : une route indépendante par sortie OBS (Twitch, YouTube, Kick, TikTok, Restream, RTMP personnalisé).
- **Reconnexions protégées** : si l'encodeur se reconnecte avec un délai actif, le délai est reconstruit, sans retour silencieux au direct.
- **Codecs inchangés** : H.264/AAC, Enhanced RTMP (HEVC, AV1, VP9, Opus, FLAC, AC-3, E-AC-3, MP3), multipiste.
- **Diagnostic des réglages OBS** par route, d'après des limites de plateformes datées.
- **OBS sur un autre PC** : entrée réseau local facultative, protégée par un secret propre au PC.
- **Intégrations** : dock OBS, overlay navigateur avec éditeur, raccourcis globaux, plugin Stream Deck.
- **Confidentialité** : la clé de stream reste dans OBS. Seule requête sortante du moteur : la liste des serveurs Twitch, sur clic.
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
- **Raccourcis globaux** : Couper et Panique depuis n'importe quelle fenêtre.
- **API locale** : [docs/API.md](docs/API.md).

## FAQ

**Windows affiche « Windows a protégé votre ordinateur ».** L'installateur n'a pas de certificat d'éditeur payant. Vérifiez l'empreinte avec `SHA256SUMS.txt`, puis **Informations complémentaires → Exécuter quand même**.

**Est-ce validé avec un vrai OBS et de vraies plateformes ?** Le relais est testé sur un banc FFmpeg synthétique. Twitch Enhanced Broadcasting, les essais longs, Streamlabs, Aitum Vertical et un Stream Deck physique ne sont pas encore qualifiés. Testez en privé avant un direct public.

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
