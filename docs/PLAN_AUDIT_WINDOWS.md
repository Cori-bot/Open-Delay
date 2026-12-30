# Audit RustSec de la version Windows

Identifier les avis RustSec qui concernent la compilation Windows d’Open-Delay tout en conservant la visibilité sur toutes les dépendances du projet.

## Périmètre

- Conserver l’audit complet de Cargo.lock sans exclusion. Les six avertissements actuels restent visibles.
- **Tolérance zéro sous Windows.** Faire échouer la CI pour toute vulnérabilité ou tout avertissement RustSec touchant une dépendance de la version Windows, y compris celles nécessaires à la compilation. Les défauts de sûreté, les abandons de maintenance et les versions retirées sont bloquants.
- Surveiller automatiquement les mises à jour de Tauri et de ses plugins.
- Conserver le point de retour local `avant-audit-windows` sur `14b0c87`.

## Contrôle mis en place

La CI conserve le contrôle global de [checks.yml](../.github/workflows/checks.yml). Le second contrôle croise les avis du rapport RustSec avec les dépendances de `open-delay-desktop` pour `x86_64-pc-windows-msvc`, selon les options de la version publiée. Il inclut les dépendances de compilation et exclut celles réservées aux tests.

Le script croise les versions sélectionnées par `cargo tree` avec les identités de `cargo metadata`. Cette seconde commande seule peut inclure des options activées ailleurs dans le workspace. Une source ambiguë bloque le contrôle.

**Fréquence retenue.** Vérifier la révision de tête de chaque push et pull request, puis refaire le contrôle avant publication. Conserver le déclenchement manuel. Aucun contrôle périodique entre les commits. Les commits locaux ne déclenchent pas GitHub Actions.

Signaler les mises à jour disponibles du CLI Tauri, des bibliothèques et des plugins lors de ces exécutions, sans installation automatique. Une nouvelle version seule ne constitue pas un avis RustSec.

## Critères de vérification

Vérifier que les six avis actuels restent dans le rapport global. Simuler un avis sur une version réellement compilée pour Windows et vérifier que le contrôle échoue. Une erreur de lecture du rapport doit aussi faire échouer le contrôle.

Tester aussi deux versions du même paquet et des dépendances propres à Linux, à Windows, à la compilation et aux tests.

Vérifier que la publication reste bloquée si la base RustSec est inaccessible, le graphe incomplet ou le contrôle Windows en échec.
