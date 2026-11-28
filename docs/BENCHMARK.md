# Performances mesurées (C-12)

Banc reproductible : `scripts/bench.py`. Boucle locale synthétique, sans
capture d'écran, plateforme ni clé de stream.

## Méthode

- Moteur : `open-delay-service` en build **release**
  (`cargo build --release -p open-delay-service`). Le script prend
  `target/release` s'il existe, sinon `target/debug` (avec un avertissement).
  Choix explicite : `--service`.
- Source : un fichier de 20 s pré-encodé par FFmpeg, publié en boucle
  (`-re -stream_loop -1 -c copy`) sur chaque route. Contenu : H.264 1920×1080
  30 i/s, x264 `veryfast`, CBR 6 Mb/s (`nal-hrd=cbr`, débit mesuré du fichier
  6,14 Mb/s), GOP fixe de 2 s, AAC 48 kHz stéréo 160 kb/s. Le pré-encodage
  sort le coût d'encodage x264 de la mesure. Seul le processus du moteur est
  mesuré.
- Sorties : chaque route pousse vers son propre récepteur FFmpeg local
  (`-listen 1`, copie vers `-f null`), comme `tests/media_e2e.py`.
- Délai : mode `instant`, `set_delay` 30 s envoyé quand 33 s d'historique sont
  disponibles. La phase « différée » commence quand toutes les routes ont un
  `effective_delay_ms` ≥ 29,5 s.
- Historique : `disk_bytes` couvre toute la durée du banc
  (routes × débit × (durée + 30 s) × 1,25, au moins 256 Mio), donc l'anneau ne
  boucle pas pendant la mesure. `cache_bytes` 64 Mio. Le script refuse de
  démarrer s'il reste moins de cette taille + 2 Gio sur le disque.
- Échantillonnage toutes les 1 s :
  - CPU : temps CPU du processus lu directement (`GetProcessTimes`), divisé
    par (intervalle × cœurs logiques). C'est un pourcentage de **toute la
    machine**, comme le Gestionnaire des tâches. La résolution est d'un tick
    d'horloge Windows (15,625 ms), soit environ 0,1 % sur 16 threads par
    échantillon. Le `cpu_percent` de `/api/v1/metrics` est une moyenne
    glissante sur environ 10 s. Il est enregistré à part.
  - Mémoire : `working_set_bytes` de `/api/v1/metrics`.
  - Historique : `history.used_bytes` et `write_queue_bytes` de
    `/api/v1/metrics`.
- Données du moteur : `.tmp/bench-<horodatage>/`, supprimé à la fin, même en
  cas d'échec. Résultats : `.local/bench/<horodatage>/` (`bench.json`,
  `samples.json`, `summary.txt`, journaux FFmpeg et moteur).

```powershell
cargo build --release -p open-delay-service
python scripts/bench.py --ffmpeg C:\chemin\ffmpeg.exe                       # 120 s, 1 route
python scripts/bench.py --ffmpeg C:\chemin\ffmpeg.exe --duration 60 --routes 4
python scripts/bench.py --ffmpeg C:\chemin\ffmpeg.exe --duration 600         # session longue
```

Autres options : `--delay` (s, 30 par défaut), `--bitrate` (6M par défaut) et
`--interval` (1 s par défaut).

## Résultats (27/11/2026, build release, commit 9bc121b + T13)

Machine : AMD Ryzen 7 5800XT (8 cœurs, 16 threads), 31,9 Gio de RAM,
Windows 11 Pro 10.0.26300, données sur un SSD (D:). FFmpeg 9.1 (Gyan full
build).

CPU : moyenne, p95 et max sur les échantillons de 1 s de la phase différée.

| Banc | Phase différée | CPU moy. | CPU p95 | CPU max | Mémoire de travail max | Historique utilisé max | File d'écriture max |
|---|---|---|---|---|---|---|---|
| 1 route, 120 s | 34 → 119 s (86 éch.) | 0,115 % | 0,391 % | 0,769 % | 59,7 Mio (8,1 Mio au repos) | 45,8 Mio | 0 octet (plafond 64 Mio) |
| 4 routes, 60 s | 34 → 59 s (26 éch.) | 0,517 % | 2,148 % | 2,734 % | 101,3 Mio (8,3 Mio au repos) | 173,8 Mio | 0 octet (plafond 64 Mio) |

Sur toute la durée (avant et après le délai), le CPU vaut 0,110 / 0,391 /
0,769 % avec 1 route et 0,407 / 1,758 / 2,734 % avec 4 routes. Les octets
envoyés sont du même ordre que les octets reçus sur chaque route : 91,0 /
91,5 Mo avec 1 route et environ 45,1 / 45,6 Mo par route avec 4 routes. Le
retour arrière de 30 s du mode instantané réémet du contenu déjà envoyé, ce
qui compense le retard de 30 s en fin de banc.

Limites :

- La phase différée du banc 4 routes ne dure que 26 s, ce qui donne peu
  d'échantillons pour le p95. Pour une session longue, utiliser
  `--duration 600`.
- La source est synthétique, avec du bruit pour tenir le débit CBR. OBS en
  conditions réelles peut produire des tailles de GOP différentes.
- Ces chiffres valent pour cette machine seulement. Ils ne garantissent rien
  pour une autre configuration.
